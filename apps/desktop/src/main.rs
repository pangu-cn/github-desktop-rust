use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ghd_application::{AppError, RepositoryService};
use ghd_contracts::{
    BranchRefView, CommitSummaryView, ConflictDetailsView, ConflictStageView,
    ConflictStageViewKind, DiffLineKindView, FileChangeKindView, FileChangeView, FileDiffView,
    RebasePauseKindView, RepositoryOperationView, RepositoryView,
};
use ghd_domain::{DiffLineSelection, RebaseEmptyMode, RebaseTodoAction, RebaseTodoInstruction};
use ghd_infra::GitCliEngine;
use ghd_infra::registry::{Registry, RegistryError, RepositoryId, RepositoryRecord};
use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, CursorStyle, ElementId, Entity, FocusHandle,
    KeyBinding, Render, ScrollHandle, StyleRefinement, Subscription, Window, WindowBounds,
    WindowOptions, actions, deferred, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;

mod i18n;
mod single_instance;
mod text_editor;

use i18n::{Locale, detect_system_locale, set_locale, t, tf};
use single_instance::{InstanceMessage, PrimaryInstance, Startup};
use text_editor::{Editor, bind_text_editor_keys, standard_actions};

actions!(
    ghd_text_input,
    [Backspace, Delete, Left, Right, Home, End, Enter, Paste]
);

actions!(
    ghd_diff_selection,
    [
        DiffLinePrevious,
        DiffLineNext,
        DiffLineExtendPrevious,
        DiffLineExtendNext,
        DiffLineSelectAll
    ]
);

actions!(
    ghd_focus,
    [FocusNext, FocusPrevious, CloseRepositorySwitcher]
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffLineDirection {
    Previous,
    Next,
}

const BG: u32 = 0x0d1117;
const PANEL: u32 = 0x131a24;
const PANEL_ALT: u32 = 0x1a2431;
const INPUT_BG: u32 = 0x0a0f16;
const BORDER: u32 = 0x273444;
const TEXT: u32 = 0xe6edf3;
const MUTED: u32 = 0x8b9aad;
const ACCENT: u32 = 0x6ea8fe;
const ACCENT_DARK: u32 = 0x1f6feb;
const GREEN: u32 = 0x3fb950;
const RED: u32 = 0xf85149;
const AMBER: u32 = 0xd29922;
const REGISTRY_LAST_REPOSITORY_KEY: &str = "ui.last_repository";
const LOCALE_PREFERENCE_KEY: &str = "ui.locale";
const REGISTRY_APP_DIR_NAME: &str = "Desktop Rust";
const REGISTRY_FILE_NAME: &str = "registry.sqlite3";
const REGISTRY_UNAVAILABLE_RECOVERY: &str = "Continue using repositories directly; check permissions for the app data directory and restart to restore saved repositories.";

fn recent_repository_open_focus_key(id: RepositoryId) -> String {
    format!("recent-open:{id}")
}

fn recent_repository_remove_focus_key(id: RepositoryId) -> String {
    format!("recent-remove:{id}")
}

fn recent_repository_rename_focus_key(id: RepositoryId) -> String {
    format!("recent-rename:{id}")
}

fn repository_switcher_item_focus_key(id: RepositoryId) -> String {
    format!("repository-switcher-open:{id}")
}

fn language_option_focus_key(locale: Locale) -> String {
    format!("language-option:{}", locale.tag())
}

fn repository_alias_save_focus_key(id: RepositoryId) -> String {
    format!("alias-save:{id}")
}

fn repository_alias_cancel_focus_key(id: RepositoryId) -> String {
    format!("alias-cancel:{id}")
}

fn recent_repository_title(record: &RepositoryRecord) -> String {
    record
        .alias
        .clone()
        .filter(|alias| !alias.is_empty())
        .unwrap_or_else(|| {
            record
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| record.path.display().to_string())
        })
}

#[derive(Debug, Clone)]
struct UiError {
    code: String,
    message: String,
    recovery: Option<String>,
}

impl UiError {
    fn from_app(error: AppError) -> Self {
        let code = error.code().to_owned();
        let recovery = error.recovery().map(str::to_owned);
        Self {
            code,
            message: error.to_string(),
            recovery,
        }
    }

    fn local(code: &str, message: impl Into<String>, recovery: &str) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            recovery: Some(recovery.to_owned()),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal".into(),
            message: message.into(),
            recovery: Some(
                "Restart the application. If the problem persists, report the issue.".into(),
            ),
        }
    }
}

struct WriteOutcome {
    repository: RepositoryView,
    message: String,
    clear_commit_form: bool,
    clear_branch_name: bool,
    reset_history_selection: bool,
}

struct DesktopApp {
    service: Arc<RepositoryService>,
    runtime: tokio::runtime::Runtime,
    registry: Option<Registry>,
    recent_repositories: Vec<RepositoryRecord>,
    locale: Locale,

    path_value: Entity<String>,
    message_value: Entity<String>,
    branch_name_value: Entity<String>,
    conflict_editor_value: Entity<String>,
    reword_message_value: Entity<String>,
    alias_value: Entity<String>,
    alias_editor_target: Option<RepositoryId>,
    alias_editor_focus: RefCell<Option<FocusHandle>>,
    _conflict_editor_subscription: Subscription,
    _focus_lost_subscription: Subscription,
    amend: bool,
    reword_message_target: Option<String>,

    repository: Option<RepositoryView>,
    branches: Vec<BranchRefView>,
    branches_loading: bool,
    history: Vec<CommitSummaryView>,
    history_loading: bool,
    selected_branch: Option<String>,
    selected_commit: Option<String>,
    selected_commit_range: Option<Vec<String>>,
    cherry_pick_allow_empty: bool,
    rebase_empty_mode: RebaseEmptyMode,
    rebase_todo_editor: Option<RebaseTodoEditorState>,
    rebase_todo_loading: bool,
    selected_file: Option<String>,
    pending_discard: Option<String>,
    pending_delete_branch: Option<String>,
    pending_operation_control: Option<PendingOperationControl>,
    pending_operation_start: Option<PendingOperationStart>,
    pending_conflict_side: Option<PendingConflictSide>,
    pending_conflict_save: Option<PendingConflictSave>,
    conflict_editor_path: Option<String>,
    conflict_editor_baseline: Option<ConflictEditorBaseline>,
    diff: Option<FileDiffView>,
    selected_hunks: BTreeSet<usize>,
    selected_lines: BTreeSet<DiffLineSelection>,
    line_selection_anchor: Option<DiffLineSelection>,
    line_selection_focus: Option<DiffLineSelection>,
    diff_keyboard_focus: FocusHandle,
    /// Stable focus handles for every actionable non-text control, keyed by a
    /// logical id. Keeping them on the app means focus survives re-renders
    /// (rows are rebuilt every frame), while only controls that are actually
    /// painted join the window's tab order for that frame.
    control_focus: RefCell<HashMap<String, FocusHandle>>,
    diff_scroll_handle: ScrollHandle,
    conflict_editor_scroll: ScrollHandle,
    message_editor_scroll: ScrollHandle,
    reword_message_editor_scroll: ScrollHandle,
    conflict: Option<ConflictDetailsView>,
    conflict_show_combined_diff: bool,
    diff_staged: Option<bool>,
    diff_loading: bool,
    diff_error: Option<UiError>,

    working: bool,
    repository_picker_open: bool,
    repository_switcher_open: bool,
    window_handle: Option<AnyWindowHandle>,
    registry_backup_dialog_open: bool,
    pending_registry_restore: Option<PathBuf>,
    writing: bool,
    error: Option<UiError>,
    status_message: String,

    view_generation: u64,
    branches_generation: u64,
    history_generation: u64,
    diff_generation: u64,
    rebase_todo_generation: u64,
}

enum SelectedContent {
    Diff(FileDiffView),
    Conflict(ConflictDetailsView),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingOperationStart {
    Rebase {
        branch_full_name: String,
        empty_mode: RebaseEmptyMode,
    },
    CherryPick {
        commit_oid: String,
        allow_empty: bool,
    },
    CherryPickRange {
        commit_oids: Vec<String>,
        allow_empty: bool,
    },
    Revert {
        commit_oid: String,
    },
}

#[derive(Debug, Clone)]
struct RebaseTodoRow {
    commit_oid: String,
    subject: String,
    action: RebaseTodoAction,
    exec_command: Entity<String>,
}

#[derive(Debug, Clone)]
struct RebaseTodoEditorState {
    repository_id: String,
    target_full_name: String,
    target_name: String,
    base_revision: u32,
    plan_id: u64,
    rows: Vec<RebaseTodoRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingOperationControl {
    Abort(RepositoryOperationView),
    Skip(RepositoryOperationView),
    Quit(RepositoryOperationView),
}

impl PendingOperationControl {
    fn operation(self) -> RepositoryOperationView {
        match self {
            Self::Abort(operation) | Self::Skip(operation) | Self::Quit(operation) => operation,
        }
    }

    fn action_label(self) -> &'static str {
        match self {
            Self::Abort(_) => "abort",
            Self::Skip(_) => "skip",
            Self::Quit(_) => "quit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingConflictSide {
    path: String,
    stage: ConflictStageViewKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingConflictSave {
    path: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConflictEditorBaseline {
    Missing,
    Text(String),
}

impl ConflictEditorBaseline {
    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Missing => text.is_empty(),
            Self::Text(saved) => saved == text,
        }
    }

    fn expected_text(&self) -> Option<&str> {
        match self {
            Self::Missing => None,
            Self::Text(saved) => Some(saved),
        }
    }
}

/// Wires an actionable element into the tab order and gives it an accessible
/// role and name. GPUI translates Enter/Space on a focused element that has a
/// click listener into that same listener, so mouse and keyboard activation
/// share one code path (including the disabled-state guards in the handler).
trait ActionableElement {
    fn action_focus(
        self,
        focus: &FocusHandle,
        role: gpui::Role,
        label: impl Into<gpui::SharedString>,
    ) -> Self;
}

impl ActionableElement for gpui::Stateful<gpui::Div> {
    fn action_focus(
        self,
        focus: &FocusHandle,
        role: gpui::Role,
        label: impl Into<gpui::SharedString>,
    ) -> Self {
        self.track_focus(focus)
            .role(role)
            .aria_label(label)
            .focus(|style| style.border_color(rgb(ACCENT)).bg(rgb(0x213a5c)))
    }
}

impl DesktopApp {
    fn new_with_registry(
        window: &mut Window,
        cx: &mut Context<Self>,
        initial_path: String,
        registry: Option<Registry>,
    ) -> Self {
        let locale = registry
            .as_ref()
            .and_then(|registry| {
                registry
                    .get_preference(LOCALE_PREFERENCE_KEY)
                    .ok()
                    .flatten()
            })
            .and_then(|tag| Locale::from_tag(&tag))
            .unwrap_or_else(i18n::current_locale);
        set_locale(locale);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("ghd-git-worker")
            .build()
            .expect("failed to start the Git worker runtime");
        let path_value = cx.new(|_| initial_path);
        let message_value = cx.new(|_| String::new());
        let branch_name_value = cx.new(|_| String::new());
        let conflict_editor_value = cx.new(|_| String::new());
        let reword_message_value = cx.new(|_| String::new());
        let alias_value = cx.new(|_| String::new());
        let diff_keyboard_focus = cx.focus_handle().tab_stop(true);
        let control_focus = RefCell::new(HashMap::new());
        let conflict_editor_subscription = cx.observe(&conflict_editor_value, |this, value, cx| {
            if this
                .pending_conflict_save
                .as_ref()
                .is_some_and(|pending| pending.text != *value.read(cx))
            {
                this.pending_conflict_save = None;
                this.status_message =
                    "The conflict draft changed; review it and select Save changes again.".into();
            }
            cx.notify();
        });
        let focus_lost_subscription = cx.on_focus_lost(window, |this, window, cx| {
            // A focused inline action can unmount after it runs (confirmations,
            // running operations, follow-up panels). Restore focus to a
            // persistent top-bar action instead of leaving it attached to a
            // removed element, so the next Tab/Enter continues from usable UI.
            let focus_key = if this.repository.is_some() {
                "action:refresh-repository"
            } else {
                "action:open-repository"
            };
            let focus_handle = this.action_focus(focus_key, cx);
            window.focus(&focus_handle, cx);
        });
        let mut app = Self {
            service: Arc::new(RepositoryService::new(Arc::new(GitCliEngine::default()))),
            runtime,
            registry,
            recent_repositories: Vec::new(),
            locale,
            path_value,
            message_value,
            branch_name_value,
            conflict_editor_value,
            reword_message_value,
            alias_value,
            alias_editor_target: None,
            alias_editor_focus: RefCell::new(None),
            _conflict_editor_subscription: conflict_editor_subscription,
            _focus_lost_subscription: focus_lost_subscription,
            amend: false,
            reword_message_target: None,
            repository: None,
            branches: Vec::new(),
            branches_loading: false,
            history: Vec::new(),
            history_loading: false,
            selected_branch: None,
            selected_commit: None,
            selected_commit_range: None,
            cherry_pick_allow_empty: false,
            rebase_empty_mode: RebaseEmptyMode::Drop,
            rebase_todo_editor: None,
            rebase_todo_loading: false,
            selected_file: None,
            pending_discard: None,
            pending_delete_branch: None,
            pending_operation_control: None,
            pending_operation_start: None,
            pending_conflict_side: None,
            pending_conflict_save: None,
            conflict_editor_path: None,
            conflict_editor_baseline: None,
            diff: None,
            selected_hunks: BTreeSet::new(),
            selected_lines: BTreeSet::new(),
            line_selection_anchor: None,
            line_selection_focus: None,
            diff_keyboard_focus,
            control_focus,
            diff_scroll_handle: ScrollHandle::default(),
            conflict_editor_scroll: ScrollHandle::default(),
            message_editor_scroll: ScrollHandle::default(),
            reword_message_editor_scroll: ScrollHandle::default(),
            conflict: None,
            conflict_show_combined_diff: false,
            diff_staged: None,
            diff_loading: false,
            diff_error: None,
            working: false,
            repository_picker_open: false,
            repository_switcher_open: false,
            window_handle: Some(window.window_handle()),
            registry_backup_dialog_open: false,
            pending_registry_restore: None,
            writing: false,
            error: None,
            status_message: t("status.initial").into(),
            view_generation: 0,
            branches_generation: 0,
            history_generation: 0,
            diff_generation: 0,
            rebase_todo_generation: 0,
        };
        if let Err(error) = app.refresh_recent_repositories() {
            app.error = Some(UiError::local(
                "registry_unavailable",
                format!("Could not read saved repositories: {error}"),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            app.status_message = "Saved repositories could not be loaded.".into();
        }
        app
    }

    fn refresh_recent_repositories(&mut self) -> Result<(), RegistryError> {
        let Some(registry) = self.registry.as_ref() else {
            self.recent_repositories.clear();
            return Ok(());
        };
        self.recent_repositories = registry.list_repositories()?;
        Ok(())
    }

    /// Opens or closes the top-bar switcher. Opening rereads the registry so the
    /// menu reflects the current most-recent order.
    fn toggle_repository_switcher(&mut self, cx: &mut Context<Self>) {
        if self.working || self.repository_picker_open {
            return;
        }
        if self.repository_switcher_open {
            self.repository_switcher_open = false;
            cx.notify();
            return;
        }
        if let Err(error) = self.refresh_recent_repositories() {
            self.error = Some(UiError::local(
                "registry_unavailable",
                format!("Could not read saved repositories: {error}"),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message = "Saved repositories could not be loaded.".into();
        }
        self.repository_switcher_open = true;
        cx.notify();
    }

    fn close_repository_switcher(&mut self, cx: &mut Context<Self>) {
        if !self.repository_switcher_open {
            return;
        }
        self.repository_switcher_open = false;
        cx.notify();
    }

    /// Switches the UI language, records the choice in the SQLite preferences,
    /// and redraws. The in-memory language still changes when the preference
    /// write fails; the error explains that it will not survive a restart.
    fn select_locale(&mut self, locale: Locale, cx: &mut Context<Self>) {
        if self.locale == locale {
            return;
        }
        self.locale = locale;
        set_locale(locale);
        let failure = self.registry.as_mut().and_then(|registry| {
            registry
                .set_preference(LOCALE_PREFERENCE_KEY, locale.tag())
                .err()
        });
        if let Some(error) = failure {
            self.error = Some(UiError::local(
                "registry_unavailable",
                tf("language.save_failed", &[("error", &error.to_string())]),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
        }
        self.status_message = tf("language.changed", &[("language", locale.native_name())]);
        cx.notify();
    }

    /// Starts polling the single-instance listener from the UI thread. The
    /// listener thread only queues authenticated messages; this task is where
    /// they are applied to the UI, so window activation, path changes, and
    /// repository opens stay on the GPUI context.
    fn start_single_instance_polling(
        &mut self,
        primary: Arc<PrimaryInstance>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let messages = primary.take_messages();
                if messages.is_empty() {
                    continue;
                }
                let result = this.update(cx, |app, cx| {
                    for message in messages {
                        app.handle_instance_message(message, cx);
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Applies one message forwarded by a second launch: bring the existing
    /// window forward, then optionally open the path through the normal UI
    /// open flow. A second launch never writes Git state directly, and while a
    /// repository operation is in flight the path request is refused visibly
    /// instead of being queued or interleaved with the running operation.
    fn handle_instance_message(&mut self, message: InstanceMessage, cx: &mut Context<Self>) {
        if let Some(handle) = self.window_handle {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
        let Some(path) = message.path else {
            return;
        };
        if self.working {
            let path = path.to_string_lossy();
            self.error = Some(UiError::local(
                "repository_busy",
                format!(
                    "A second launch asked to open {path}, but a repository operation is still running."
                ),
                "Wait for the current operation to finish, then open that repository again.",
            ));
            self.status_message =
                "Another launch could not open its repository while an operation is running."
                    .into();
            cx.notify();
            return;
        }
        let path_text = path.to_string_lossy().into_owned();
        self.path_value.update(cx, |value, cx| {
            *value = path_text;
            cx.notify();
        });
        self.open_repository(cx);
    }

    /// Records a successfully opened repository and makes it the startup
    /// preference. Failure is non-fatal: the repository stays usable and a
    /// visible error explains that saved repositories are unavailable.
    fn remember_opened_repository(&mut self, root_path: &str) {
        let result = match self.registry.as_mut() {
            Some(registry) => (|| -> Result<(), RegistryError> {
                let record = registry.add_or_get_repository(Path::new(root_path))?;
                registry.touch_repository(record.id)?;
                registry.set_preference(REGISTRY_LAST_REPOSITORY_KEY, &record.id.to_string())?;
                Ok(())
            })(),
            None => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    "Repository opened, but saved repositories are unavailable in this session.",
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message =
                    "Repository opened; saved repositories are unavailable.".into();
                return;
            }
        };
        if let Err(error) = result {
            self.error = Some(UiError::local(
                "registry_unavailable",
                format!("Repository opened, but its registry entry could not be saved: {error}"),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message =
                "Repository opened; the repository registry could not be updated.".into();
        } else if let Err(error) = self.refresh_recent_repositories() {
            self.error = Some(UiError::local(
                "registry_unavailable",
                format!(
                    "Repository opened, but the recent repository list could not be read: {error}"
                ),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message =
                "Repository opened; the recent repository list could not be updated.".into();
        }
    }

    fn open_recent_repository(
        &mut self,
        id: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        self.repository_switcher_open = false;
        let Some(record) = self
            .recent_repositories
            .iter()
            .find(|record| record.id == id)
            .cloned()
        else {
            self.error = Some(UiError::local(
                "recent_repository_missing",
                "The selected recent repository is no longer in the saved list.",
                "Choose another recent repository or open a path directly.",
            ));
            self.status_message = "The recent repository is no longer saved.".into();
            cx.notify();
            return;
        };
        if !record.path.is_dir() {
            self.error = Some(UiError::local(
                "recent_repository_unavailable",
                format!(
                    "The saved repository folder is missing or inaccessible: {}",
                    record.path.display()
                ),
                "Restore the folder at that path, remove the entry from Recent repositories, or open another repository.",
            ));
            self.status_message = "The saved repository folder is unavailable.".into();
            cx.notify();
            return;
        }

        // The clicked recent entry unmounts when the repository view replaces
        // the welcome page. Hand focus to the persistent Open button in the
        // top bar first, so keyboard focus is never left on a removed element.
        let focus_handle = self.action_focus("action:open-repository", cx);
        window.focus(&focus_handle, cx);
        self.clear_repository_alias_edit(cx);
        self.pending_registry_restore = None;
        let path = record.path.to_string_lossy().into_owned();
        self.path_value.update(cx, |value, cx| {
            *value = path;
            cx.notify();
        });
        self.open_repository(cx);
    }

    fn forget_recent_repository(
        &mut self,
        id: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(removed_index) = self
            .recent_repositories
            .iter()
            .position(|record| record.id == id)
        else {
            self.error = Some(UiError::local(
                "recent_repository_missing",
                "The selected recent repository is no longer in the saved list.",
                "Choose another recent repository or open a path directly.",
            ));
            self.status_message = "The recent repository is no longer saved.".into();
            cx.notify();
            return;
        };

        let id_text = id.to_string();
        let result = match self.registry.as_mut() {
            Some(registry) => (|| -> Result<bool, RegistryError> {
                let removed = registry.remove_repository(id)?;
                if removed
                    && registry
                        .get_preference(REGISTRY_LAST_REPOSITORY_KEY)?
                        .as_deref()
                        == Some(id_text.as_str())
                {
                    registry.remove_preference(REGISTRY_LAST_REPOSITORY_KEY)?;
                }
                Ok(removed)
            })(),
            None => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    "Saved repositories are not available in this session.",
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message = "Saved repositories are unavailable.".into();
                cx.notify();
                return;
            }
        };
        let removed = match result {
            Ok(removed) => removed,
            Err(error) => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    format!("Could not remove the saved repository: {error}"),
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message = "The recent repository could not be removed.".into();
                cx.notify();
                return;
            }
        };
        if let Err(error) = self.refresh_recent_repositories() {
            self.error = Some(UiError::local(
                "registry_unavailable",
                format!(
                    "The repository was removed, but the recent list could not be refreshed: {error}"
                ),
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message = "The recent repository list could not be refreshed.".into();
            cx.notify();
            return;
        }

        if self.alias_editor_target == Some(id) {
            self.clear_repository_alias_edit(cx);
        }
        if removed {
            self.error = None;
            self.status_message = "Removed the repository from Recent repositories.".into();
        } else {
            self.error = Some(UiError::local(
                "recent_repository_missing",
                "That repository was already removed from the saved list.",
                "Choose another recent repository or open a path directly.",
            ));
            self.status_message = "The recent repository was already removed.".into();
        }
        // The focused Remove button is unmounted by this update. Move focus
        // to the row now at the same position, or to the persistent top-bar
        // Open button when the list is empty.
        let focus_key = self
            .recent_repositories
            .get(removed_index)
            .or_else(|| self.recent_repositories.last())
            .map(|record| recent_repository_open_focus_key(record.id))
            .unwrap_or_else(|| "action:open-repository".into());
        let focus_handle = self.action_focus(&focus_key, cx);
        window.focus(&focus_handle, cx);
        cx.notify();
    }

    fn clear_repository_alias_edit(&mut self, cx: &mut Context<Self>) {
        self.alias_editor_target = None;
        if !self.alias_value.read(cx).is_empty() {
            self.alias_value.update(cx, |value, cx| {
                value.clear();
                cx.notify();
            });
        }
    }

    fn start_editing_repository_alias(
        &mut self,
        id: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(record) = self
            .recent_repositories
            .iter()
            .find(|record| record.id == id)
            .cloned()
        else {
            self.error = Some(UiError::local(
                "recent_repository_missing",
                "The selected recent repository is no longer in the saved list.",
                "Choose another recent repository or open a path directly.",
            ));
            self.status_message = "The recent repository is no longer saved.".into();
            cx.notify();
            return;
        };

        self.alias_editor_target = Some(id);
        let alias = record.alias.clone().unwrap_or_default();
        self.alias_value.update(cx, |value, cx| {
            *value = alias;
            cx.notify();
        });
        self.error = None;
        self.status_message = format!(
            "Editing the display name for {}.",
            recent_repository_title(&record)
        );
        if let Some(focus_handle) = self.alias_editor_focus.borrow().clone() {
            window.focus(&focus_handle, cx);
        }
        cx.notify();
    }

    fn cancel_repository_alias_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.alias_editor_target else {
            return;
        };
        self.clear_repository_alias_edit(cx);
        self.error = None;
        self.status_message = "Repository alias edit cancelled.".into();
        let focus_key = if self
            .recent_repositories
            .iter()
            .any(|record| record.id == id)
        {
            recent_repository_rename_focus_key(id)
        } else {
            "action:open-repository".into()
        };
        let focus_handle = self.action_focus(&focus_key, cx);
        window.focus(&focus_handle, cx);
        cx.notify();
    }

    fn save_repository_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(id) = self.alias_editor_target else {
            return;
        };
        let alias = self.alias_value.read(cx).trim().to_owned();
        let normalized = (!alias.is_empty()).then_some(alias.as_str());
        let result = match self.registry.as_mut() {
            Some(registry) => registry.set_repository_alias(id, normalized).map(|_| ()),
            None => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    "Saved repositories are not available in this session.",
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message = "Saved repositories are unavailable.".into();
                cx.notify();
                return;
            }
        };
        if let Err(error) = result {
            match error {
                RegistryError::RepositoryNotFound { .. } => {
                    self.clear_repository_alias_edit(cx);
                    if let Err(refresh_error) = self.refresh_recent_repositories() {
                        self.error = Some(UiError::local(
                            "registry_unavailable",
                            format!(
                                "The repository no longer exists and the recent list could not be refreshed: {refresh_error}"
                            ),
                            REGISTRY_UNAVAILABLE_RECOVERY,
                        ));
                        self.status_message =
                            "The recent repository list could not be refreshed.".into();
                    } else {
                        self.error = Some(UiError::local(
                            "recent_repository_missing",
                            "That repository no longer exists in the saved list.",
                            "Choose another recent repository or open a path directly.",
                        ));
                        self.status_message = "The recent repository no longer exists.".into();
                    }
                    let focus_handle = self.action_focus("action:open-repository", cx);
                    window.focus(&focus_handle, cx);
                    cx.notify();
                    return;
                }
                error => {
                    self.error = Some(UiError::local(
                        "registry_unavailable",
                        format!("Could not save the repository alias: {error}"),
                        REGISTRY_UNAVAILABLE_RECOVERY,
                    ));
                    self.status_message = "The repository alias could not be saved.".into();
                    cx.notify();
                    return;
                }
            }
        }

        let cleared = normalized.is_none();
        self.clear_repository_alias_edit(cx);
        let refresh = self.refresh_recent_repositories();
        let focus_key = if self
            .recent_repositories
            .iter()
            .any(|record| record.id == id)
        {
            recent_repository_rename_focus_key(id)
        } else {
            "action:open-repository".into()
        };
        let focus_handle = self.action_focus(&focus_key, cx);
        window.focus(&focus_handle, cx);
        match refresh {
            Ok(()) => {
                self.error = None;
                self.status_message = if cleared {
                    "Cleared the repository alias.".into()
                } else {
                    "Saved the repository alias.".into()
                };
            }
            Err(error) => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    format!(
                        "The repository alias was saved, but the recent list could not be refreshed: {error}"
                    ),
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message = "The recent repository list could not be refreshed.".into();
            }
        }
        cx.notify();
    }

    /// Returns the stable focus handle for an actionable control. Handles are
    /// created lazily on first render and kept for the lifetime of the app so
    /// that keyboard focus survives the next frame's rebuild of the view.
    fn action_focus(&self, key: &str, cx: &App) -> FocusHandle {
        self.action_focus_with_index(key, cx, 0)
    }

    /// Returns a stable focus handle with an explicit tab index. The deferred
    /// repository-switcher rows are inserted into GPUI's tab map at paint time,
    /// after the rest of the window, so negative indexes keep them next to the
    /// top-bar trigger in visual order.
    fn action_focus_with_index(&self, key: &str, cx: &App, tab_index: isize) -> FocusHandle {
        self.control_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true).tab_index(tab_index))
            .clone()
    }

    fn conflict_editor_editable(details: &ConflictDetailsView) -> bool {
        !details.worktree_present || details.worktree_text.is_some()
    }

    fn unsaved_conflict_draft(&self, cx: &App) -> bool {
        let Some(baseline) = self.conflict_editor_baseline.as_ref() else {
            return false;
        };
        self.conflict_editor_path.is_some()
            && !baseline.matches(self.conflict_editor_value.read(cx).as_str())
    }

    fn reset_conflict_editor_state(&mut self, cx: &mut Context<Self>) {
        self.conflict_editor_path = None;
        self.conflict_editor_baseline = None;
        self.pending_conflict_save = None;
        if !self.conflict_editor_value.read(cx).is_empty() {
            self.conflict_editor_value.update(cx, |value, cx| {
                value.clear();
                cx.notify();
            });
        }
    }

    fn install_conflict_details(&mut self, details: ConflictDetailsView, cx: &mut Context<Self>) {
        let path = details.path.clone();
        let next_baseline = if !details.worktree_present {
            Some(ConflictEditorBaseline::Missing)
        } else {
            details
                .worktree_text
                .clone()
                .map(ConflictEditorBaseline::Text)
        };
        let keep_draft = self.unsaved_conflict_draft(cx)
            && self.conflict_editor_path.as_deref() == Some(path.as_str())
            && next_baseline.is_some();
        if keep_draft {
            // A failed save still refreshes the authoritative snapshot.
            // Keep the user's draft, but compare it with the new worktree
            // baseline rather than the stale text that was loaded earlier.
            self.conflict_editor_baseline = next_baseline;
        } else if let Some(baseline) = next_baseline {
            let initial = match &baseline {
                ConflictEditorBaseline::Missing => String::new(),
                ConflictEditorBaseline::Text(text) => text.clone(),
            };
            if self.conflict_editor_value.read(cx).as_str() != initial {
                self.conflict_editor_value.update(cx, |value, cx| {
                    *value = initial;
                    cx.notify();
                });
            }
            self.conflict_editor_path = Some(path);
            self.conflict_editor_baseline = Some(baseline);
        } else {
            // Binary or non-UTF-8 worktree content cannot be edited as text.
            self.reset_conflict_editor_state(cx);
        }
        self.pending_conflict_save = None;
        self.conflict = Some(details);
    }

    fn block_on_unsaved_conflict_draft(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        if !self.unsaved_conflict_draft(cx) {
            return false;
        }
        self.error = Some(UiError::local(
            "invalid_input",
            format!("unsaved conflict edits must be saved or discarded before you {action}"),
            "Select Save changes in the conflict editor to write the draft, or select Discard draft first.",
        ));
        self.status_message =
            format!("Unsaved conflict edits. Save or discard the draft before you {action}.");
        cx.notify();
        true
    }

    fn block_on_rebase_todo_plan(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        if self.rebase_todo_editor.is_none() && !self.rebase_todo_loading {
            return false;
        }
        self.error = Some(UiError::local(
            "invalid_input",
            format!("finish or cancel the interactive rebase plan before you {action}"),
            "Select Start interactive rebase or Cancel in the plan editor first.",
        ));
        self.status_message = "Finish or cancel the interactive rebase plan first.".into();
        cx.notify();
        true
    }

    // ------------------------------------------------------------------
    // Commands sent from the GPUI view.
    // ------------------------------------------------------------------

    fn browse_for_repository_folder(&mut self, cx: &mut Context<Self>) {
        if self.working || self.repository_picker_open {
            return;
        }
        if self.block_on_rebase_todo_plan("choose another repository folder", cx) {
            return;
        }
        if self.block_on_unsaved_conflict_draft("choose another repository folder", cx) {
            return;
        }
        self.repository_switcher_open = false;

        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a Git repository folder".into()),
        });
        self.repository_picker_open = true;
        self.error = None;
        self.status_message = "Choose a repository folder...".into();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let response = receiver.await;
            let _ = this.update(cx, |this, cx| {
                this.repository_picker_open = false;
                match response {
                    Ok(Ok(Some(paths))) => {
                        let Some(selected) = paths.into_iter().next() else {
                            this.status_message = "Folder selection cancelled.".into();
                            cx.notify();
                            return;
                        };
                        let Some(path) = selected.to_str() else {
                            this.error = Some(UiError::local(
                                "invalid_input",
                                "The selected repository path is not valid Unicode.",
                                "Choose another folder or type the path in the top bar.",
                            ));
                            this.status_message =
                                "The selected folder path is not supported.".into();
                            cx.notify();
                            return;
                        };
                        let path = path.to_owned();
                        this.path_value.update(cx, |value, cx| {
                            *value = path;
                            cx.notify();
                        });
                        this.open_repository(cx);
                    }
                    Ok(Ok(None)) => {
                        this.status_message = "Folder selection cancelled.".into();
                    }
                    Ok(Err(error)) => {
                        this.error = Some(UiError::local(
                            "repository_picker_unavailable",
                            format!("Could not open the folder chooser: {error}"),
                            "Type or paste the repository path in the top bar instead.",
                        ));
                        this.status_message = "The folder chooser could not be opened.".into();
                    }
                    Err(error) => {
                        this.error = Some(UiError::local(
                            "repository_picker_unavailable",
                            format!("The folder chooser closed unexpectedly: {error:?}"),
                            "Try Browse again or type the repository path in the top bar.",
                        ));
                        this.status_message = "The folder chooser closed unexpectedly.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn backup_registry_to_file(&mut self, cx: &mut Context<Self>) {
        if self.working
            || self.repository_picker_open
            || self.registry_backup_dialog_open
            || self.pending_registry_restore.is_some()
        {
            return;
        }
        if self.registry.is_none() {
            self.error = Some(UiError::local(
                "registry_unavailable",
                "Saved repositories are not available in this session.",
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message = "Saved repositories are unavailable.".into();
            cx.notify();
            return;
        }
        let start_directory = registry_database_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .filter(|directory| directory.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&start_directory, Some("registry-backup.sqlite3"));
        self.registry_backup_dialog_open = true;
        self.error = None;
        self.status_message = "Choose where to save the registry backup...".into();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let response = receiver.await;
            let _ = this.update(cx, |this, cx| {
                this.registry_backup_dialog_open = false;
                match response {
                    Ok(Ok(Some(destination))) => {
                        let result = match this.registry.as_ref() {
                            Some(registry) => registry.backup_to(&destination),
                            None => {
                                this.error = Some(UiError::local(
                                    "registry_unavailable",
                                    "Saved repositories are not available in this session.",
                                    REGISTRY_UNAVAILABLE_RECOVERY,
                                ));
                                this.status_message = "Saved repositories are unavailable.".into();
                                cx.notify();
                                return;
                            }
                        };
                        match result {
                            Ok(()) => {
                                this.error = None;
                                this.status_message =
                                    format!("Saved registry backup to {}.", destination.display());
                            }
                            Err(error) => {
                                this.error = Some(UiError::local(
                                    "registry_backup_failed",
                                    format!("Could not save the registry backup: {error}"),
                                    "Choose a writable destination and try again; the current registry was not changed.",
                                ));
                                this.status_message =
                                    "The registry backup could not be saved.".into();
                            }
                        }
                    }
                    Ok(Ok(None)) => {
                        this.status_message = "Registry backup cancelled.".into();
                    }
                    Ok(Err(error)) => {
                        this.error = Some(UiError::local(
                            "registry_backup_failed",
                            format!("Could not open the registry backup save dialog: {error}"),
                            "Try again or type a path directly when opening a repository.",
                        ));
                        this.status_message =
                            "The registry backup save dialog could not be opened.".into();
                    }
                    Err(error) => {
                        this.error = Some(UiError::local(
                            "registry_backup_failed",
                            format!("The registry backup save dialog closed unexpectedly: {error:?}"),
                            "Try again; the current registry was not changed.",
                        ));
                        this.status_message =
                            "The registry backup save dialog closed unexpectedly.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_registry_restore_file(&mut self, cx: &mut Context<Self>) {
        if self.working
            || self.repository_picker_open
            || self.registry_backup_dialog_open
            || self.pending_registry_restore.is_some()
        {
            return;
        }
        if self.registry.is_none() {
            self.error = Some(UiError::local(
                "registry_unavailable",
                "Saved repositories are not available in this session.",
                REGISTRY_UNAVAILABLE_RECOVERY,
            ));
            self.status_message = "Saved repositories are unavailable.".into();
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a registry backup to restore".into()),
        });
        self.registry_backup_dialog_open = true;
        self.error = None;
        self.status_message = "Choose a registry backup to restore...".into();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let response = receiver.await;
            let _ = this.update(cx, |this, cx| {
                this.registry_backup_dialog_open = false;
                match response {
                    Ok(Ok(Some(paths))) => {
                        let Some(path) = paths.into_iter().next() else {
                            this.status_message = "Registry restore cancelled.".into();
                            cx.notify();
                            return;
                        };
                        if !path.is_file() {
                            this.error = Some(UiError::local(
                                "registry_restore_failed",
                                format!(
                                    "The selected registry backup is not a regular file: {}",
                                    path.display()
                                ),
                                "Choose a registry SQLite backup file, or cancel and keep the current registry.",
                            ));
                            this.status_message =
                                "The selected registry backup is not a file.".into();
                        } else {
                            this.clear_repository_alias_edit(cx);
                            this.error = None;
                            this.pending_registry_restore = Some(path);
                            this.status_message =
                                "Review the confirmation before restoring the registry backup."
                                    .into();
                        }
                    }
                    Ok(Ok(None)) => {
                        this.status_message = "Registry restore cancelled.".into();
                    }
                    Ok(Err(error)) => {
                        this.error = Some(UiError::local(
                            "registry_restore_failed",
                            format!("Could not open the registry backup chooser: {error}"),
                            "Try again or check that the backup file is readable.",
                        ));
                        this.status_message =
                            "The registry backup chooser could not be opened.".into();
                    }
                    Err(error) => {
                        this.error = Some(UiError::local(
                            "registry_restore_failed",
                            format!(
                                "The registry backup chooser closed unexpectedly: {error:?}"
                            ),
                            "Try again; the current registry was not changed.",
                        ));
                        this.status_message =
                            "The registry backup chooser closed unexpectedly.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_registry_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(path) = self.pending_registry_restore.clone() else {
            return;
        };
        let result = match self.registry.as_mut() {
            Some(registry) => registry.restore_from(&path),
            None => {
                self.error = Some(UiError::local(
                    "registry_unavailable",
                    "Saved repositories are not available in this session.",
                    REGISTRY_UNAVAILABLE_RECOVERY,
                ));
                self.status_message = "Saved repositories are unavailable.".into();
                cx.notify();
                return;
            }
        };
        match result {
            Ok(()) => {
                self.pending_registry_restore = None;
                self.clear_repository_alias_edit(cx);
                let refresh = self.refresh_recent_repositories();
                let focus_handle = self.action_focus("action:restore-registry-backup", cx);
                window.focus(&focus_handle, cx);
                if let Err(error) = refresh {
                    self.error = Some(UiError::local(
                        "registry_unavailable",
                        format!(
                            "The registry was restored, but the recent repository list could not be read: {error}"
                        ),
                        REGISTRY_UNAVAILABLE_RECOVERY,
                    ));
                    self.status_message =
                        "The recent repository list could not be refreshed.".into();
                } else {
                    self.error = None;
                    self.status_message = format!("Restored the registry from {}.", path.display());
                }
            }
            Err(error) => {
                self.error = Some(UiError::local(
                    "registry_restore_failed",
                    format!("Could not restore the registry backup: {error}"),
                    "Choose a valid current-schema registry backup, or cancel and keep the existing registry.",
                ));
                self.status_message = "The registry backup could not be restored.".into();
            }
        }
        cx.notify();
    }

    fn cancel_registry_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_registry_restore.take().is_none() {
            return;
        }
        self.error = None;
        self.status_message = "Registry restore cancelled.".into();
        let focus_handle = self.action_focus("action:restore-registry-backup", cx);
        window.focus(&focus_handle, cx);
        cx.notify();
    }

    fn open_repository(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        self.repository_switcher_open = false;
        if self.block_on_rebase_todo_plan("open another repository", cx) {
            return;
        }
        if self.block_on_unsaved_conflict_draft("open another repository", cx) {
            return;
        }
        let path = self.path_value.read(cx).trim().to_owned();
        if path.is_empty() {
            self.error = Some(UiError::local(
                "invalid_input",
                "Enter the path to a local Git repository.",
                "Type or paste an absolute or relative path, then press Open.",
            ));
            self.status_message = "Enter a repository path first.".into();
            cx.notify();
            return;
        }

        let service = self.service.clone();
        self.working = true;
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.error = None;
        self.diff_error = None;
        self.status_message = "Opening repository...".into();
        cx.notify();

        let join = self
            .runtime
            .spawn(async move { service.open_repository(Path::new(&path)).await });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                this.working = false;
                match outcome {
                    Ok(view) => {
                        this.reset_conflict_editor_state(cx);
                        this.clear_repository_alias_edit(cx);
                        this.pending_registry_restore = None;
                        this.selected_branch = None;
                        this.selected_file = None;
                        this.conflict_show_combined_diff = false;
                        this.diff = None;
                        this.conflict = None;
                        this.diff_staged = None;
                        this.branches.clear();
                        this.history.clear();
                        let root_path = view.root_path.clone();
                        this.install_view(view, cx);
                        this.error = None;
                        this.status_message =
                            "Repository opened. Reading branches, history, and changes...".into();
                        this.remember_opened_repository(&root_path);
                        this.reload_workspace(cx);
                    }
                    Err(error) => {
                        this.error = Some(error);
                        this.status_message = "Could not open the repository.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_repository(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_rebase_todo_plan("refresh the repository", cx) {
            return;
        }
        if self.block_on_unsaved_conflict_draft("refresh the repository", cx) {
            return;
        }
        if self.repository.is_none() {
            self.status_message = "Open a repository before refreshing.".into();
            cx.notify();
            return;
        }
        self.error = None;
        self.diff_error = None;
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.start_refresh(cx, false);
    }

    /// Refresh the real Git state after a failed write. Never retry the write.
    fn start_refresh(&mut self, cx: &mut Context<Self>, after_failure: bool) {
        let Some(repository) = self.repository.as_ref() else {
            self.working = false;
            return;
        };
        let repository_id = repository.repository_id.clone();
        let service = self.service.clone();

        self.working = true;
        if !after_failure {
            self.error = None;
            self.diff_error = None;
            self.status_message = "Refreshing repository from Git...".into();
        } else {
            self.status_message = "Refreshing repository state after the failed write...".into();
        }
        cx.notify();

        let worker_repository_id = repository_id.clone();
        let join = self
            .runtime
            .spawn(async move { service.get_repository_view(&worker_repository_id).await });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                this.working = false;
                this.writing = false;

                if this.repository.as_ref().map(|repo| repo.repository_id.as_str())
                    != Some(repository_id.as_str())
                {
                    cx.notify();
                    return;
                }

                match outcome {
                    Ok(view) => {
                        this.install_view(view, cx);
                        this.status_message = if after_failure {
                            "The repository was refreshed from Git. Review it before trying again."
                                .into()
                        } else {
                            "Repository view refreshed from Git.".into()
                        };
                        this.reload_workspace(cx);
                    }
                    Err(error) => {
                        if after_failure {
                            this.status_message = "The write failed and the repository could not be refreshed. Reopen the repository.".into();
                        } else {
                            this.error = Some(error);
                            this.status_message = "Could not refresh the repository.".into();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_branch(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working || self.selected_branch.as_deref() == Some(full_name.as_str()) {
            return;
        }
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.selected_commit = None;
        self.selected_commit_range = None;
        self.cherry_pick_allow_empty = false;
        self.rebase_empty_mode = RebaseEmptyMode::Drop;
        self.selected_branch = Some(full_name);
        self.history.clear();
        self.load_history(cx);
        cx.notify();
    }

    fn select_commit(&mut self, oid: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || !self.history.iter().any(|commit| commit.oid == oid) {
            return;
        }
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.selected_commit_range = None;
        self.cherry_pick_allow_empty = false;
        if self.selected_commit.as_deref() == Some(oid.as_str()) {
            self.selected_commit = None;
            self.status_message = "Commit selection cleared.".into();
        } else {
            self.selected_commit = Some(oid);
            self.status_message =
                "Commit selected. Choose Cherry-pick or Revert below the history.".into();
        }
        cx.notify();
    }

    fn extend_commit_selection(&mut self, oid: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.selected_commit.is_none() {
            self.select_commit(oid, cx);
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() {
            return;
        }
        let Some(anchor) = self.selected_commit.clone() else {
            return;
        };
        if anchor == oid {
            if self.selected_commit_range.take().is_some() {
                self.status_message =
                    "Cherry-pick range cleared; the single commit remains selected.".into();
                cx.notify();
            }
            return;
        }
        if !self.history.iter().any(|commit| commit.oid == oid) {
            return;
        }
        match linear_commit_chain_between(&self.history, &anchor, &oid) {
            Ok(Some(chain)) if chain.len() >= 2 => {
                let count = chain.len();
                self.pending_discard = None;
                self.pending_delete_branch = None;
                self.pending_operation_control = None;
                self.pending_operation_start = None;
                self.pending_conflict_side = None;
                self.selected_commit_range = Some(chain);
                self.status_message = format!(
                    "{count} commits selected for Cherry-pick, oldest to newest. Review the range button."
                );
                cx.notify();
            }
            Ok(Some(_)) => {
                self.reject_commit_range(
                    "the selected commits did not produce a multi-commit range",
                    cx,
                );
            }
            Ok(None) => {
                self.reject_commit_range(
                    "the selected commits are not on one first-parent chain in the loaded history",
                    cx,
                );
            }
            Err(reason) => self.reject_commit_range(reason, cx),
        }
    }

    fn reject_commit_range(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.error = Some(UiError::local(
            "invalid_input",
            format!("cannot select that Cherry-pick range: {reason}"),
            "Shift-click a commit on the same non-merge first-parent chain in the loaded history. Merge commits and gaps are not allowed.",
        ));
        self.status_message =
            "Cherry-pick range selection rejected. The previous selection was kept.".into();
        cx.notify();
    }

    fn toggle_cherry_pick_allow_empty(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        let Some(oid) = self.selected_commit.as_deref() else {
            return;
        };
        if !self
            .history
            .iter()
            .any(|commit| commit.oid == oid && commit.parent_oids.len() <= 1)
        {
            return;
        }
        self.cherry_pick_allow_empty = !self.cherry_pick_allow_empty;
        self.status_message = if self.cherry_pick_allow_empty {
            "Cherry-pick will use --allow-empty to preserve initially empty commits.".into()
        } else {
            "Cherry-pick will use Git's default empty-commit behavior.".into()
        };
        cx.notify();
    }

    fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("switch to another file", cx) {
            return;
        }
        let Some(view) = self.repository.as_ref() else {
            return;
        };
        let Some(file) = view.files.iter().find(|file| file.path == path) else {
            return;
        };
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        let staged = !file.unstaged;
        self.conflict_show_combined_diff = false;
        self.selected_file = Some(path);
        self.diff_staged = Some(staged);
        self.load_selected_diff(cx);
        cx.notify();
    }

    fn set_diff_mode(&mut self, staged: bool, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("switch diff sides", cx) {
            return;
        }
        let Some(view) = self.repository.as_ref() else {
            return;
        };
        let Some(file) = self
            .selected_file
            .as_deref()
            .and_then(|path| view.files.iter().find(|file| file.path == path))
        else {
            return;
        };
        if self.diff_staged == Some(staged)
            || (staged && !file.staged)
            || (!staged && !file.unstaged)
        {
            return;
        }
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.diff_staged = Some(staged);
        self.load_selected_diff(cx);
        cx.notify();
    }

    fn set_conflict_view_mode(&mut self, combined: bool, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(view) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.as_deref() else {
            return;
        };
        if !view
            .files
            .iter()
            .any(|file| file.path == path && file.conflicted)
            || self.conflict_show_combined_diff == combined
        {
            return;
        }
        self.conflict_show_combined_diff = combined;
        cx.notify();
    }

    fn request_stage(&mut self, path: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Staging {path}...");
        let failure = format!("Could not stage {path}");
        let success = format!("Staged {path}.");
        let operation = async move {
            service
                .stage_file(&repository_id, revision, &path)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_unstage(&mut self, path: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Unstaging {path}...");
        let failure = format!("Could not unstage {path}");
        let success = format!("Unstaged {path}.");
        let operation = async move {
            service
                .unstage_file(&repository_id, revision, &path)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_stage_hunk(&mut self, hunk_index: usize, cx: &mut Context<Self>) {
        self.request_hunk_stage(false, hunk_index, cx);
    }

    fn request_unstage_hunk(&mut self, hunk_index: usize, cx: &mut Context<Self>) {
        self.request_hunk_stage(true, hunk_index, cx);
    }

    fn request_hunk_stage(
        &mut self,
        source_staged: bool,
        hunk_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        if if source_staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.staged != source_staged || diff.is_binary {
            return;
        }
        if hunk_index >= diff.hunks.len() {
            return;
        }
        let fingerprint = diff.diff_fingerprint();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let hunk_number = hunk_index + 1;
        let (pending, failure, success) = if source_staged {
            (
                format!("Unstaging hunk {hunk_number} of {path}..."),
                format!("Could not unstage hunk {hunk_number} of {path}"),
                format!("Unstaged hunk {hunk_number} of {path}."),
            )
        } else {
            (
                format!("Staging hunk {hunk_number} of {path}..."),
                format!("Could not stage hunk {hunk_number} of {path}"),
                format!("Staged hunk {hunk_number} of {path}."),
            )
        };
        let operation = async move {
            let result = if source_staged {
                service
                    .unstage_hunk(&repository_id, revision, &path, hunk_index, &fingerprint)
                    .await
            } else {
                service
                    .stage_hunk(&repository_id, revision, &path, hunk_index, &fingerprint)
                    .await
            };
            result.map(|repository| WriteOutcome {
                repository,
                message: success,
                clear_commit_form: false,
                clear_branch_name: false,
                reset_history_selection: false,
            })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn toggle_hunk_selection(&mut self, hunk_index: usize, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.is_binary {
            return;
        }
        if if diff.staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        if hunk_index >= diff.hunks.len() {
            return;
        }
        let selected = if !self.selected_hunks.remove(&hunk_index) {
            self.selected_lines.clear();
            self.selected_hunks.insert(hunk_index);
            true
        } else {
            false
        };
        self.line_selection_anchor = None;
        self.line_selection_focus = None;
        let count = self.selected_hunks.len();
        self.status_message = if count == 0 {
            format!("No hunks selected for {path}.")
        } else if selected {
            format!("{count} hunk(s) selected in {path}.")
        } else {
            format!("{count} hunk(s) still selected in {path}.")
        };
        cx.notify();
    }

    fn toggle_line_selection(
        &mut self,
        hunk_index: usize,
        line_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.is_binary {
            return;
        }
        if if diff.staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        let Some(line) = diff
            .hunks
            .get(hunk_index)
            .and_then(|hunk| hunk.lines.get(line_index))
        else {
            return;
        };
        if !matches!(
            line.kind,
            DiffLineKindView::Addition | DiffLineKindView::Deletion
        ) {
            return;
        }
        let selection = DiffLineSelection {
            hunk_index,
            line_index,
        };
        let selected = if !self.selected_lines.remove(&selection) {
            self.selected_hunks.clear();
            self.selected_lines.insert(selection);
            true
        } else {
            false
        };
        // A normal click starts a new range anchor even if it just toggled the
        // line off; shift-click always extends from the most recent plain click.
        self.line_selection_anchor = Some(selection);
        self.line_selection_focus = Some(selection);
        let count = self.selected_lines.len();
        self.status_message = if count == 0 {
            format!("No diff lines selected for {path}.")
        } else if selected {
            format!("{count} line(s) selected in {path}.")
        } else {
            format!("{count} line(s) still selected in {path}.")
        };
        cx.notify();
    }

    fn extend_line_selection(
        &mut self,
        hunk_index: usize,
        line_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.is_binary {
            return;
        }
        if if diff.staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        let Some(anchor) = self.line_selection_anchor else {
            // Without a plain-click anchor, Shift-click behaves like clicking
            // the line normally and establishes the first anchor.
            self.toggle_line_selection(hunk_index, line_index, cx);
            return;
        };
        let target = DiffLineSelection {
            hunk_index,
            line_index,
        };
        let selectable = |selection: DiffLineSelection| {
            diff.hunks
                .get(selection.hunk_index)
                .and_then(|hunk| hunk.lines.get(selection.line_index))
                .is_some_and(|line| {
                    matches!(
                        line.kind,
                        DiffLineKindView::Addition | DiffLineKindView::Deletion
                    )
                })
        };
        if !selectable(anchor) || !selectable(target) {
            // A stale anchor behaves like starting over at the clicked line.
            self.line_selection_anchor = None;
            self.line_selection_focus = None;
            self.toggle_line_selection(hunk_index, line_index, cx);
            return;
        }
        let (low, high) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        let range = selectable_diff_lines_in(diff)
            .into_iter()
            .filter(|selection| *selection >= low && *selection <= high)
            .collect::<Vec<_>>();
        self.selected_hunks.clear();
        self.selected_lines = range.iter().copied().collect();
        self.line_selection_focus = Some(target);
        let count = range.len();
        self.status_message = format!(
            "{count} line(s) selected in {path}. Shift-click another line to move the range endpoint in either direction."
        );
        cx.notify();
    }

    /// All lines that can be selected by keyboard in the current diff, in
    /// display order. `None` means this diff side cannot stage line changes or
    /// a write is in progress.
    fn selectable_diff_lines(&self) -> Option<Vec<DiffLineSelection>> {
        if self.working {
            return None;
        }
        let repository = self.repository.as_ref()?;
        let path = self.selected_file.as_deref()?;
        let file = repository.files.iter().find(|file| file.path == path)?;
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return None;
        }
        let diff = self.diff.as_ref()?;
        if diff.path.as_str() != path || diff.is_binary {
            return None;
        }
        if if diff.staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return None;
        }
        Some(selectable_diff_lines_in(diff))
    }

    fn move_diff_line_selection(
        &mut self,
        direction: DiffLineDirection,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(selectable) = self.selectable_diff_lines() else {
            return;
        };
        let (Some(first), Some(last)) = (selectable.first().copied(), selectable.last().copied())
        else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let valid = |selection: DiffLineSelection| selectable.binary_search(&selection).is_ok();
        let current = self
            .line_selection_focus
            .filter(|selection| valid(*selection))
            .or_else(|| {
                self.line_selection_anchor
                    .filter(|selection| valid(*selection))
            });
        let target = match current {
            Some(current) => {
                let index = selectable
                    .binary_search(&current)
                    .expect("the current line was validated against this diff");
                match direction {
                    DiffLineDirection::Previous => selectable[index.saturating_sub(1)],
                    DiffLineDirection::Next => selectable[(index + 1).min(selectable.len() - 1)],
                }
            }
            None => match direction {
                DiffLineDirection::Previous => last,
                DiffLineDirection::Next => first,
            },
        };
        let anchor = if extend {
            self.line_selection_anchor
                .filter(|selection| valid(*selection))
                .unwrap_or(target)
        } else {
            target
        };
        let range = if extend {
            let (low, high) = if anchor <= target {
                (anchor, target)
            } else {
                (target, anchor)
            };
            selectable
                .iter()
                .copied()
                .filter(|selection| *selection >= low && *selection <= high)
                .collect::<Vec<_>>()
        } else {
            vec![target]
        };
        let count = range.len();
        let scroll_index = self
            .diff
            .as_ref()
            .and_then(|diff| diff_line_scroll_index(diff, target));
        self.selected_hunks.clear();
        self.selected_lines = range.into_iter().collect();
        self.line_selection_anchor = Some(anchor);
        self.line_selection_focus = Some(target);
        self.status_message = format!(
            "{count} line(s) selected in {path}. Up/Down moves; Shift+Up/Down extends or shrinks the range from the anchor; Ctrl/Cmd+A selects all changed lines."
        );
        if let Some(index) = scroll_index {
            self.diff_scroll_handle.scroll_to_item(index);
        }
        cx.notify();
    }

    fn select_all_diff_lines(&mut self, cx: &mut Context<Self>) {
        let Some(selectable) = self.selectable_diff_lines() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let (Some(first), Some(last)) = (selectable.first().copied(), selectable.last().copied())
        else {
            self.status_message = format!("No changed lines can be selected in {path}.");
            cx.notify();
            return;
        };
        let scroll_index = self
            .diff
            .as_ref()
            .and_then(|diff| diff_line_scroll_index(diff, last));
        self.selected_hunks.clear();
        self.selected_lines = selectable.iter().copied().collect();
        self.line_selection_anchor = Some(first);
        self.line_selection_focus = Some(last);
        let count = self.selected_lines.len();
        self.status_message = format!(
            "{count} line(s) selected in {path}. Shift+Up shrinks from the end; Shift+Down re-extends; click a line to start a new anchor."
        );
        if let Some(index) = scroll_index {
            self.diff_scroll_handle.scroll_to_item(index);
        }
        cx.notify();
    }

    fn clear_diff_selection(&mut self, cx: &mut Context<Self>) {
        if self.working || (self.selected_hunks.is_empty() && self.selected_lines.is_empty()) {
            return;
        }
        self.selected_hunks.clear();
        self.selected_lines.clear();
        self.line_selection_anchor = None;
        self.line_selection_focus = None;
        self.status_message = "Diff selection cleared.".into();
        cx.notify();
    }

    fn request_selected_hunks(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.is_binary {
            return;
        }
        let source_staged = diff.staged;
        if if source_staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        if !self.selected_lines.is_empty()
            || self.selected_hunks.is_empty()
            || self
                .selected_hunks
                .iter()
                .any(|index| *index >= diff.hunks.len())
        {
            return;
        }
        let hunk_indices: Vec<usize> = self.selected_hunks.iter().copied().collect();
        let count = hunk_indices.len();
        let fingerprint = diff.diff_fingerprint();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let (pending, failure, success) = if source_staged {
            (
                format!("Unstaging {count} selected hunks of {path}..."),
                format!("Could not unstage the selected hunks of {path}"),
                format!("Unstaged {count} selected hunks of {path}."),
            )
        } else {
            (
                format!("Staging {count} selected hunks of {path}..."),
                format!("Could not stage the selected hunks of {path}"),
                format!("Staged {count} selected hunks of {path}."),
            )
        };
        let operation = async move {
            let result = if source_staged {
                service
                    .unstage_hunks(&repository_id, revision, &path, &hunk_indices, &fingerprint)
                    .await
            } else {
                service
                    .stage_hunks(&repository_id, revision, &path, &hunk_indices, &fingerprint)
                    .await
            };
            result.map(|repository| WriteOutcome {
                repository,
                message: success,
                clear_commit_form: false,
                clear_branch_name: false,
                reset_history_selection: false,
            })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_selected_lines(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if file.conflicted || file.kind != FileChangeKindView::Modified {
            return;
        }
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.is_binary {
            return;
        }
        let source_staged = diff.staged;
        if if source_staged {
            !file.staged
        } else {
            !file.unstaged
        } {
            return;
        }
        if self.selected_lines.is_empty()
            || !self.selected_hunks.is_empty()
            || !self.selected_lines.iter().all(|selection| {
                diff.hunks
                    .get(selection.hunk_index)
                    .and_then(|hunk| hunk.lines.get(selection.line_index))
                    .is_some_and(|line| {
                        matches!(
                            line.kind,
                            DiffLineKindView::Addition | DiffLineKindView::Deletion
                        )
                    })
            })
        {
            return;
        }
        if diff.line_selection_changes_no_newline_boundary(
            diff.staged,
            self.selected_lines.iter().copied(),
        ) {
            self.error = Some(UiError::local(
                "invalid_input",
                "this line selection changes an unselected no-final-newline boundary; include the paired change on that boundary or select the whole hunk",
                "Select the other changed line on that no-final-newline boundary, or clear this selection and use the whole-hunk action.",
            ));
            self.status_message = "This line selection cannot be applied alone because it changes an unselected no-final-newline boundary. Include the paired change or select the whole hunk.".into();
            cx.notify();
            return;
        }
        let line_selections: Vec<DiffLineSelection> = self.selected_lines.iter().copied().collect();
        let count = line_selections.len();
        let fingerprint = diff.diff_fingerprint();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let (pending, failure, success) = if source_staged {
            (
                format!("Unstaging {count} selected lines of {path}..."),
                format!("Could not unstage the selected lines of {path}"),
                format!("Unstaged {count} selected lines of {path}."),
            )
        } else {
            (
                format!("Staging {count} selected lines of {path}..."),
                format!("Could not stage the selected lines of {path}"),
                format!("Staged {count} selected lines of {path}."),
            )
        };
        let operation = async move {
            let result = if source_staged {
                service
                    .unstage_lines(
                        &repository_id,
                        revision,
                        &path,
                        &line_selections,
                        &fingerprint,
                    )
                    .await
            } else {
                service
                    .stage_lines(
                        &repository_id,
                        revision,
                        &path,
                        &line_selections,
                        &fingerprint,
                    )
                    .await
            };
            result.map(|repository| WriteOutcome {
                repository,
                message: success,
                clear_commit_form: false,
                clear_branch_name: false,
                reset_history_selection: false,
            })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_discard_confirmation(&mut self, path: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            return;
        };
        if !file.unstaged || file.conflicted || file.original_path.is_some() {
            return;
        }
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.pending_discard = Some(path.clone());
        self.status_message =
            format!("Review the confirmation before discarding unstaged changes to {path}.");
        cx.notify();
    }

    fn cancel_discard(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.pending_discard.take().is_some() {
            self.status_message = "Discard cancelled. No file was changed.".into();
            cx.notify();
        }
    }

    fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(path) = self.pending_discard.clone() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Discarding unstaged changes to {path}...");
        let failure = format!("Could not discard unstaged changes to {path}");
        let success = format!("Discarded unstaged changes to {path}.");
        let operation = async move {
            service
                .discard_unstaged_file(&repository_id, revision, &path)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_create_branch(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let name = self.branch_name_value.read(cx).trim().to_owned();
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.branch.unborn {
            self.error = Some(UiError::local(
                "invalid_input",
                "create a first commit before creating another branch",
                "Commit at least one change, then create a branch.",
            ));
            self.status_message = "The first commit is required before creating a branch.".into();
            cx.notify();
            return;
        }
        if name.is_empty() {
            self.error = Some(UiError::local(
                "invalid_input",
                "branch name must not be empty",
                "Type a branch name, then press Create.",
            ));
            self.status_message = "Enter a branch name first.".into();
            cx.notify();
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Creating and switching to branch {name}...");
        let failure = format!("Could not create branch {name}");
        let success = format!("Created and switched to branch {name}.");
        let operation = async move {
            service
                .create_branch(&repository_id, revision, &name)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: true,
                    reset_history_selection: true,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_switch_branch(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let display_name = full_name
            .strip_prefix("refs/heads/")
            .unwrap_or(&full_name)
            .to_owned();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Switching to branch {display_name}...");
        let failure = format!("Could not switch to branch {display_name}");
        let success = format!("Switched to branch {display_name}.");
        let operation = async move {
            service
                .switch_branch(&repository_id, revision, &full_name)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: true,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_delete_branch_confirmation(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.repository.is_none() {
            return;
        }
        let Some(branch) = self
            .branches
            .iter()
            .find(|branch| branch.full_name == full_name)
        else {
            return;
        };
        if branch.kind != ghd_contracts::BranchKindView::Local || branch.is_head {
            return;
        }
        self.pending_discard = None;
        self.pending_delete_branch = Some(full_name);
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.status_message = format!(
            "Review the confirmation before deleting branch {}.",
            branch.name
        );
        cx.notify();
    }

    fn cancel_delete_branch(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.pending_delete_branch.take().is_some() {
            self.status_message = "Branch deletion cancelled. No branch was changed.".into();
            cx.notify();
        }
    }

    fn confirm_delete_branch(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(full_name) = self.pending_delete_branch.clone() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let display_name = full_name
            .strip_prefix("refs/heads/")
            .unwrap_or(&full_name)
            .to_owned();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Deleting branch {display_name}...");
        let failure = format!("Could not delete branch {display_name}");
        let success = format!("Deleted branch {display_name}.");
        let operation = async move {
            service
                .delete_branch(&repository_id, revision, &full_name)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: true,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_merge_branch(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() {
            return;
        }
        let display_name = full_name
            .strip_prefix("refs/heads/")
            .unwrap_or(&full_name)
            .to_owned();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Merging branch {display_name}...");
        let failure = format!("Merge of branch {display_name} did not complete cleanly");
        let success = format!("Merged branch {display_name}.");
        let operation = async move {
            service
                .merge_branch(&repository_id, revision, &full_name)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: true,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_rebase_branch_confirmation(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        let Some(target) = self.branches.iter().find(|branch| {
            branch.full_name == full_name
                && branch.kind == ghd_contracts::BranchKindView::Local
                && !branch.is_head
        }) else {
            return;
        };
        let target_name = target.name.clone();
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_conflict_side = None;
        self.pending_operation_start = Some(PendingOperationStart::Rebase {
            branch_full_name: full_name,
            empty_mode: self.rebase_empty_mode,
        });
        self.status_message = format!(
            "Review the confirmation before rebasing onto {target_name} with {}.",
            rebase_empty_mode_label(self.rebase_empty_mode)
        );
        cx.notify();
    }

    fn set_rebase_empty_mode(&mut self, mode: RebaseEmptyMode, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        self.rebase_empty_mode = mode;
        if let Some(PendingOperationStart::Rebase { empty_mode, .. }) =
            self.pending_operation_start.as_mut()
        {
            *empty_mode = mode;
        }
        self.status_message = format!(
            "Rebase empty-commit mode: {}.",
            rebase_empty_mode_label(mode)
        );
        cx.notify();
    }

    fn request_open_rebase_todo(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.working || self.rebase_todo_loading {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        let Some(target_name) = self
            .branches
            .iter()
            .find(|branch| {
                branch.full_name == full_name
                    && branch.kind == ghd_contracts::BranchKindView::Local
                    && !branch.is_head
            })
            .map(|branch| branch.name.clone())
        else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.pending_conflict_save = None;
        self.error = None;
        self.diff_error = None;
        self.rebase_todo_generation = self.rebase_todo_generation.wrapping_add(1);
        let generation = self.rebase_todo_generation;
        self.rebase_todo_loading = true;
        self.status_message = format!("Loading commits to replay onto {target_name}...");
        cx.notify();

        let service = self.service.clone();
        let worker_repository_id = repository_id.clone();
        let service_full_name = full_name.clone();
        let join = self.runtime.spawn(async move {
            service
                .rebase_todo_plan(&worker_repository_id, &service_full_name)
                .await
        });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if this.rebase_todo_generation != generation {
                    return;
                }
                this.rebase_todo_loading = false;
                match outcome {
                    Ok(commits) => {
                        let Some(repository) = this.repository.as_ref() else {
                            return;
                        };
                        if repository.repository_id != repository_id {
                            return;
                        }
                        let count = commits.len();
                        let rows = commits
                            .into_iter()
                            .map(|commit| RebaseTodoRow {
                                commit_oid: commit.oid,
                                subject: commit.subject,
                                action: RebaseTodoAction::Pick,
                                exec_command: cx.new(|_| String::new()),
                            })
                            .collect();
                        this.rebase_todo_editor = Some(RebaseTodoEditorState {
                            repository_id: repository_id.clone(),
                            target_full_name: full_name.clone(),
                            target_name: target_name.clone(),
                            base_revision: repository.revision,
                            plan_id: generation,
                            rows,
                        });
                        this.error = None;
                        this.status_message = if count == 0 {
                            format!("No commits to replay onto {target_name}.")
                        } else {
                            format!(
                                "Review or reorder {count} commit(s), then start the interactive rebase onto {target_name}."
                            )
                        };
                        cx.notify();
                    }
                    Err(error) => {
                        this.error = Some(error);
                        this.status_message =
                            format!("Could not load commits to replay onto {target_name}.");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn cycle_rebase_todo_action(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some((label, oid, subject)) = self.rebase_todo_editor.as_mut().and_then(|editor| {
            let row = editor.rows.get_mut(index)?;
            row.action = row.action.next();
            Some((
                row.action.label(),
                row.commit_oid.clone(),
                row.subject.clone(),
            ))
        }) else {
            return;
        };
        self.error = None;
        self.status_message = format!("{label} selected for {} \"{subject}\".", short_oid(&oid));
        cx.notify();
    }

    fn move_rebase_todo_row(&mut self, index: usize, offset: isize, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(destination) = self.rebase_todo_editor.as_mut().and_then(|editor| {
            let destination = index.checked_add_signed(offset)?;
            if destination >= editor.rows.len() {
                return None;
            }
            editor.rows.swap(index, destination);
            Some(destination)
        }) else {
            return;
        };
        self.error = None;
        self.status_message = format!("Moved commit to position {}.", destination + 1);
        cx.notify();
    }

    fn cancel_rebase_todo(&mut self, cx: &mut Context<Self>) {
        if self.working || self.rebase_todo_loading {
            return;
        }
        if self.rebase_todo_editor.take().is_some() {
            self.rebase_todo_generation = self.rebase_todo_generation.wrapping_add(1);
            self.error = None;
            self.status_message =
                "Interactive rebase plan cancelled. No Git command was run.".into();
            cx.notify();
        }
    }

    fn request_start_rebase_todo(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("start an interactive rebase", cx) {
            return;
        }
        let Some(editor) = self.rebase_todo_editor.as_ref() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.repository_id != editor.repository_id {
            self.error = Some(UiError::local(
                "invalid_input",
                "the repository changed after the interactive rebase plan was loaded",
                "Cancel the plan, reload the repository, and load a fresh plan.",
            ));
            self.status_message =
                "The rebase plan is stale. Cancel it and load a fresh plan.".into();
            cx.notify();
            return;
        }
        if let Some(message) = rebase_todo_local_error(&editor.rows, cx) {
            self.error = Some(UiError::local(
                "invalid_input",
                message.clone(),
                "Adjust the interactive rebase plan, then start again.",
            ));
            self.status_message = message;
            cx.notify();
            return;
        }
        let repository_id = editor.repository_id.clone();
        let revision = editor.base_revision;
        let target_full_name = editor.target_full_name.clone();
        let target_name = editor.target_name.clone();
        let empty_mode = self.rebase_empty_mode;
        let todo = editor
            .rows
            .iter()
            .map(|row| RebaseTodoInstruction {
                commit_oid: row.commit_oid.clone(),
                action: row.action,
                exec_command: row
                    .action
                    .needs_exec_command()
                    .then(|| row.exec_command.read(cx).trim().to_owned()),
            })
            .collect::<Vec<_>>();
        self.rebase_todo_editor = None;
        self.error = None;
        self.diff_error = None;
        let service = self.service.clone();
        let pending = format!("Starting the interactive rebase onto {target_name}...");
        let failure = format!("Interactive rebase onto {target_name} did not start");
        let operation = async move {
            service
                .rebase_interactive(
                    &repository_id,
                    revision,
                    &target_full_name,
                    empty_mode,
                    &todo,
                )
                .await
                .map(|repository| {
                    let message = if repository.operation == Some(RepositoryOperationView::Rebase) {
                        "Interactive rebase paused; review the operation banner to continue or abort."
                            .to_owned()
                    } else {
                        format!("Interactive rebase onto {target_name} completed.")
                    };
                    WriteOutcome {
                        repository,
                        message,
                        clear_commit_form: false,
                        clear_branch_name: false,
                        reset_history_selection: true,
                    }
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_cherry_pick_commit_confirmation(&mut self, oid: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        if self.selected_commit.as_deref() != Some(oid.as_str())
            || !self
                .history
                .iter()
                .any(|commit| commit.oid == oid && commit.parent_oids.len() <= 1)
        {
            return;
        }
        let short = short_oid(&oid);
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_conflict_side = None;
        let allow_empty = self.cherry_pick_allow_empty;
        let active_range = self
            .selected_commit_range
            .as_ref()
            .filter(|range| range.len() >= 2)
            .cloned();
        if let Some(range_oids) = active_range {
            if !range_oids.iter().any(|commit_oid| commit_oid == &oid) {
                return;
            }
            let chain = linear_commit_chain_between(
                &self.history,
                &range_oids[0],
                &range_oids[range_oids.len() - 1],
            );
            if !matches!(chain, Ok(Some(chain)) if chain == range_oids) {
                self.reject_commit_range(
                    "the selected range is no longer a contiguous first-parent chain in the loaded history",
                    cx,
                );
                return;
            }
            let count = range_oids.len();
            self.pending_operation_start = Some(PendingOperationStart::CherryPickRange {
                commit_oids: range_oids,
                allow_empty,
            });
            self.status_message = if allow_empty {
                format!(
                    "Review the confirmation before cherry-picking {count} commits with --allow-empty."
                )
            } else {
                format!("Review the confirmation before cherry-picking {count} commits.")
            };
        } else {
            self.pending_operation_start = Some(PendingOperationStart::CherryPick {
                commit_oid: oid,
                allow_empty,
            });
            self.status_message = if allow_empty {
                format!("Review the confirmation before cherry-picking {short} with --allow-empty.")
            } else {
                format!("Review the confirmation before cherry-picking {short}.")
            };
        }
        cx.notify();
    }

    fn request_revert_commit_confirmation(&mut self, oid: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() || repository.branch.unborn || repository.branch.detached
        {
            return;
        }
        if self.selected_commit.as_deref() != Some(oid.as_str())
            || !self
                .history
                .iter()
                .any(|commit| commit.oid == oid && commit.parent_oids.len() <= 1)
        {
            return;
        }
        let short = short_oid(&oid);
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_conflict_side = None;
        self.pending_operation_start = Some(PendingOperationStart::Revert { commit_oid: oid });
        self.status_message = format!("Review the confirmation before reverting {short}.");
        cx.notify();
    }

    fn cancel_start_operation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.pending_operation_start.take().is_some() {
            self.status_message = "Operation start cancelled. No Git command was run.".into();
            cx.notify();
        }
    }

    fn confirm_start_operation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(pending) = self.pending_operation_start.clone() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation.is_some() {
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let (pending_message, failure_message, success_message) = match &pending {
            PendingOperationStart::Rebase {
                branch_full_name, ..
            } => {
                let target = branch_full_name
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch_full_name);
                (
                    format!("Rebasing onto {target}..."),
                    format!("Rebase onto {target} did not complete cleanly"),
                    format!("Rebased the current branch onto {target}."),
                )
            }
            PendingOperationStart::CherryPick { commit_oid, .. } => {
                let short = short_oid(commit_oid);
                (
                    format!("Cherry-picking {short}..."),
                    format!("Cherry-pick of {short} did not complete cleanly"),
                    format!("Cherry-picked {short}."),
                )
            }
            PendingOperationStart::CherryPickRange { commit_oids, .. } => {
                let count = commit_oids.len();
                (
                    format!("Cherry-picking {count} commits..."),
                    "Cherry-pick range did not complete cleanly".to_owned(),
                    format!("Cherry-picked {count} commits."),
                )
            }
            PendingOperationStart::Revert { commit_oid } => {
                let short = short_oid(commit_oid);
                (
                    format!("Reverting {short}..."),
                    format!("Revert of {short} did not complete cleanly"),
                    format!("Reverted {short}."),
                )
            }
        };
        let operation = async move {
            let result = match pending {
                PendingOperationStart::Rebase {
                    branch_full_name,
                    empty_mode,
                } => {
                    service
                        .rebase_branch_with_empty_mode(
                            &repository_id,
                            revision,
                            &branch_full_name,
                            empty_mode,
                        )
                        .await
                }
                PendingOperationStart::CherryPick {
                    commit_oid,
                    allow_empty,
                } => {
                    service
                        .cherry_pick_commit(&repository_id, revision, &commit_oid, allow_empty)
                        .await
                }
                PendingOperationStart::CherryPickRange {
                    commit_oids,
                    allow_empty,
                } => {
                    service
                        .cherry_pick_commits(&repository_id, revision, &commit_oids, allow_empty)
                        .await
                }
                PendingOperationStart::Revert { commit_oid } => {
                    service
                        .revert_commit(&repository_id, revision, &commit_oid)
                        .await
                }
            };
            result.map(|repository| WriteOutcome {
                repository,
                message: success_message,
                clear_commit_form: false,
                clear_branch_name: false,
                reset_history_selection: true,
            })
        };
        self.run_write(cx, pending_message, failure_message, operation);
    }

    fn request_take_conflict_side_confirmation(
        &mut self,
        path: String,
        stage: ConflictStageViewKind,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("take a conflict side", cx) {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if !matches!(
            stage,
            ConflictStageViewKind::Ours | ConflictStageViewKind::Theirs
        ) || !repository
            .files
            .iter()
            .any(|file| file.path == path && file.conflicted)
        {
            return;
        }
        let Some(details) = self.conflict.as_ref() else {
            return;
        };
        if details.path != path || !details.stages.iter().any(|entry| entry.stage == stage) {
            return;
        }
        let label = stage.label();
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.pending_conflict_save = None;
        self.pending_conflict_side = Some(PendingConflictSide {
            path: path.clone(),
            stage,
        });
        self.status_message = format!("Review the confirmation before taking {label} for {path}.");
        cx.notify();
    }

    fn cancel_take_conflict_side(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.pending_conflict_side.take().is_some() {
            self.status_message =
                "Taking a conflict side was cancelled. The working tree was not changed.".into();
            cx.notify();
        }
    }

    fn confirm_take_conflict_side(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(pending) = self.pending_conflict_side.clone() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if !repository
            .files
            .iter()
            .any(|file| file.path == pending.path && file.conflicted)
        {
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let label = pending.stage.label();
        let path = pending.path.clone();
        let stage = pending.stage;
        let pending_message = format!("Taking {label} for {path}...");
        let failure_message = format!("Could not take {label} for {path}");
        let success_message =
            format!("Took {label} for {path}. Review the file, then mark it resolved.");
        let operation = async move {
            service
                .take_conflict_side(&repository_id, revision, &path, stage)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success_message,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_write(cx, pending_message, failure_message, operation);
    }

    fn request_save_conflict_draft(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(details) = self.conflict.as_ref() else {
            return;
        };
        let Some(path) = self.conflict_editor_path.clone() else {
            return;
        };
        if details.path != path
            || !Self::conflict_editor_editable(details)
            || !self.unsaved_conflict_draft(cx)
        {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if !repository
            .files
            .iter()
            .any(|file| file.path == path && file.conflicted)
        {
            return;
        }
        let text = self.conflict_editor_value.read(cx).clone();
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.pending_conflict_save = Some(PendingConflictSave {
            path: path.clone(),
            text,
        });
        self.status_message =
            format!("Review the confirmation before saving your edits to {path}.");
        cx.notify();
    }

    fn cancel_save_conflict_draft(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.pending_conflict_save.take().is_some() {
            self.status_message =
                "Saving the conflict draft was cancelled. The working tree was not changed.".into();
            cx.notify();
        }
    }

    fn discard_conflict_draft(&mut self, cx: &mut Context<Self>) {
        if self.working || !self.unsaved_conflict_draft(cx) {
            return;
        }
        let Some(baseline) = self.conflict_editor_baseline.as_ref() else {
            return;
        };
        let original = match baseline {
            ConflictEditorBaseline::Missing => String::new(),
            ConflictEditorBaseline::Text(saved) => saved.clone(),
        };
        self.pending_conflict_save = None;
        self.conflict_editor_value.update(cx, |value, cx| {
            *value = original;
            cx.notify();
        });
        self.status_message =
            "Discarded the unsaved conflict draft. The working tree was not changed.".into();
        cx.notify();
    }

    fn confirm_save_conflict_draft(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(pending) = self.pending_conflict_save.clone() else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(details) = self.conflict.as_ref() else {
            return;
        };
        let current_text = self.conflict_editor_value.read(cx).clone();
        if self.conflict_editor_path.as_deref() != Some(pending.path.as_str())
            || details.path != pending.path
            || !Self::conflict_editor_editable(details)
            || current_text != pending.text
            || !repository
                .files
                .iter()
                .any(|file| file.path == pending.path && file.conflicted)
        {
            self.pending_conflict_save = None;
            self.error = Some(UiError::local(
                "invalid_input",
                "the conflict draft changed before it could be saved",
                "Review the draft and select Save changes again.",
            ));
            self.status_message =
                "The conflict draft changed before saving. Review it and try again.".into();
            cx.notify();
            return;
        }
        let expected_text = match self.conflict_editor_baseline.as_ref() {
            Some(baseline) => baseline.expected_text().map(str::to_owned),
            None => return,
        };
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let path = pending.path.clone();
        let text = pending.text.clone();
        let pending_message = format!("Saving your edits to {path}...");
        let failure_message = format!("Could not save your conflict edits to {path}");
        let success_message = format!(
            "Saved your edits to {path}. The index is still unmerged; review the file and mark it resolved."
        );
        let operation = async move {
            service
                .save_conflict_worktree_file(
                    &repository_id,
                    revision,
                    &path,
                    expected_text.as_deref(),
                    &text,
                )
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success_message,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_conflict_save_write(cx, pending_message, failure_message, operation);
    }

    fn request_mark_conflict_resolved(&mut self, path: String, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if !repository
            .files
            .iter()
            .any(|file| file.path == path && file.conflicted)
        {
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = format!("Marking {path} as resolved...");
        let failure = format!("Could not mark {path} as resolved");
        let success = format!("Marked {path} as resolved.");
        let operation = async move {
            service
                .mark_conflict_resolved(&repository_id, revision, &path)
                .await
                .map(|repository| WriteOutcome {
                    repository,
                    message: success,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: false,
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_continue_operation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let Some(pending_operation) = repository.operation else {
            return;
        };
        if repository.files.iter().any(|file| file.conflicted) {
            return;
        }
        let title = operation_title(pending_operation);
        let label = pending_operation.label();
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let message_pause_kind = if pending_operation == RepositoryOperationView::Rebase {
            repository.rebase_pause.as_ref().and_then(|pause| {
                matches!(
                    pause.kind,
                    RebasePauseKindView::Reword
                        | RebasePauseKindView::Squash
                        | RebasePauseKindView::FixupMessage
                )
                .then_some(pause.kind)
            })
        } else {
            None
        };
        let pause_message = if let Some(kind) = message_pause_kind {
            let message_label = match kind {
                RebasePauseKindView::Reword => "Reword",
                RebasePauseKindView::Squash => "Squash",
                RebasePauseKindView::FixupMessage => "Fixup -c",
                _ => unreachable!("only message-edit pauses reach this branch"),
            };
            let message = self.reword_message_value.read(cx).trim().to_owned();
            if message.is_empty() {
                self.error = Some(UiError::local(
                    "invalid_input",
                    format!("{message_label} message must not be empty"),
                    "Enter a commit message, then select Apply message & continue.",
                ));
                self.status_message = format!(
                    "Enter a {} message before continuing the rebase.",
                    message_label.to_lowercase()
                );
                cx.notify();
                return;
            }
            Some(message)
        } else {
            None
        };
        let service = self.service.clone();
        let (pending, failure, success) = match message_pause_kind {
            Some(RebasePauseKindView::Reword) => (
                "Applying the reword message and continuing...".to_owned(),
                "Could not apply the reword message".to_owned(),
                "Reword message applied; the rebase continued.".to_owned(),
            ),
            Some(RebasePauseKindView::Squash) => (
                "Applying the squash message and continuing...".to_owned(),
                "Could not apply the squash message".to_owned(),
                "Squash message applied; the rebase continued.".to_owned(),
            ),
            Some(RebasePauseKindView::FixupMessage) => (
                "Applying the fixup -c message and continuing...".to_owned(),
                "Could not apply the fixup -c message".to_owned(),
                "Fixup message applied; the rebase continued.".to_owned(),
            ),
            _ => (
                format!("Continuing {label}..."),
                format!("Could not continue {label}"),
                format!("{title} completed."),
            ),
        };
        let operation = async move {
            let applied_message = message_pause_kind;
            let result = match (message_pause_kind, pause_message) {
                (Some(RebasePauseKindView::Reword), Some(message)) => {
                    service
                        .reword_paused_commit(&repository_id, revision, &message)
                        .await
                }
                (Some(RebasePauseKindView::Squash), Some(message)) => {
                    service
                        .squash_paused_commit(&repository_id, revision, &message)
                        .await
                }
                (Some(RebasePauseKindView::FixupMessage), Some(message)) => {
                    service
                        .fixup_message_paused_commit(&repository_id, revision, &message)
                        .await
                }
                _ => service.continue_operation(&repository_id, revision).await,
            };
            result.map(|repository| {
                let message = if repository.operation == Some(RepositoryOperationView::Rebase)
                    && repository.rebase_pause.is_some()
                {
                    match applied_message {
                        Some(RebasePauseKindView::Reword) => {
                            "Reword message applied; review the operation banner for the next step."
                                .to_owned()
                        }
                        Some(RebasePauseKindView::Squash) => {
                            "Squash message applied; review the operation banner for the next step."
                                .to_owned()
                        }
                        Some(RebasePauseKindView::FixupMessage) => {
                            "Fixup message applied; review the operation banner for the next step."
                                .to_owned()
                        }
                        _ => "Rebase paused; review the operation banner to continue or abort."
                            .to_owned(),
                    }
                } else {
                    success
                };
                WriteOutcome {
                    repository,
                    message,
                    clear_commit_form: false,
                    clear_branch_name: false,
                    reset_history_selection: true,
                }
            })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_keep_empty_rebase_commit(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation != Some(RepositoryOperationView::Rebase)
            || repository.files.iter().any(|file| file.conflicted)
            || repository.rebase_pause.as_ref().map(|pause| pause.kind)
                != Some(RebasePauseKindView::EmptyCommit)
        {
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let pending = "Keeping the empty rebase commit...".to_owned();
        let failure = "Could not keep the empty rebase commit".to_owned();
        let success = "Kept the empty commit and continued the rebase.".to_owned();
        let operation = async move {
            service
                .keep_empty_rebase_commit(&repository_id, revision)
                .await
                .map(|repository| {
                    let message = if repository.operation == Some(RepositoryOperationView::Rebase)
                        && repository.rebase_pause.is_some()
                    {
                        "Empty commit kept; review the operation banner for the next step."
                            .to_owned()
                    } else {
                        success
                    };
                    WriteOutcome {
                        repository,
                        message,
                        clear_commit_form: false,
                        clear_branch_name: false,
                        reset_history_selection: true,
                    }
                })
        };
        self.run_write(cx, pending, failure, operation);
    }

    fn request_operation_control_confirmation(
        &mut self,
        pending: PendingOperationControl,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        if repository.operation != Some(pending.operation()) {
            return;
        }
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = Some(pending);
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        let label = pending.operation().label();
        self.status_message = match pending {
            PendingOperationControl::Abort(_) => {
                format!("Review the confirmation before aborting the {label}.")
            }
            PendingOperationControl::Skip(_) => {
                format!("Review the confirmation before skipping the current {label} step.")
            }
            PendingOperationControl::Quit(_) => {
                format!("Review the confirmation before quitting the {label}.")
            }
        };
        cx.notify();
    }

    fn request_abort_operation_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("abort the operation", cx) {
            return;
        }
        let Some(operation) = self.repository.as_ref().and_then(|repo| repo.operation) else {
            return;
        };
        self.request_operation_control_confirmation(PendingOperationControl::Abort(operation), cx);
    }

    fn request_skip_operation_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("skip the current operation step", cx) {
            return;
        }
        let Some(operation) = self.repository.as_ref().and_then(|repo| repo.operation) else {
            return;
        };
        if operation == RepositoryOperationView::Merge {
            return;
        }
        if operation == RepositoryOperationView::Rebase
            && self
                .repository
                .as_ref()
                .and_then(|repository| repository.rebase_pause.as_ref())
                .is_some_and(|pause| !rebase_pause_allows_skip(pause.kind))
        {
            return;
        }
        self.request_operation_control_confirmation(PendingOperationControl::Skip(operation), cx);
    }

    fn request_quit_operation_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.block_on_unsaved_conflict_draft("quit the operation", cx) {
            return;
        }
        let Some(operation) = self.repository.as_ref().and_then(|repo| repo.operation) else {
            return;
        };
        self.request_operation_control_confirmation(PendingOperationControl::Quit(operation), cx);
    }

    fn cancel_operation_control(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if let Some(pending) = self.pending_operation_control.take() {
            self.status_message = format!(
                "{} {} cancelled. The operation is still in progress.",
                operation_title(pending.operation()),
                pending.action_label()
            );
            cx.notify();
        }
    }

    fn confirm_operation_control(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(pending) = self.pending_operation_control else {
            return;
        };
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let operation_value = pending.operation();
        if repository.operation != Some(operation_value) {
            self.pending_operation_control = None;
            self.status_message = "The operation state changed; review the refreshed view.".into();
            cx.notify();
            return;
        }
        let label = operation_value.label();
        let title = operation_title(operation_value);
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let service = self.service.clone();
        let (pending_message, failure_message, success_message) = match pending {
            PendingOperationControl::Abort(_) => (
                format!("Aborting {label}..."),
                format!("Could not abort {label}"),
                format!("{title} aborted."),
            ),
            PendingOperationControl::Skip(_) => (
                format!("Skipping the current {label} step..."),
                format!("Could not skip the current {label} step"),
                format!("Skipped the current {label} step."),
            ),
            PendingOperationControl::Quit(operation) => (
                format!("Quitting {label}..."),
                format!("Could not quit {label}"),
                match operation {
                    RepositoryOperationView::Merge => {
                        "Quit the merge. Git's merge state was cleared; the index and working tree were left unchanged.".into()
                    }
                    RepositoryOperationView::Rebase => {
                        "Quit the rebase. Git's rebase state was cleared; HEAD remains where it was and the index and working tree were left unchanged.".into()
                    }
                    RepositoryOperationView::CherryPick => {
                        "Quit the cherry-pick. Git's operation state was cleared; the index and working tree were left unchanged.".into()
                    }
                    RepositoryOperationView::Revert => {
                        "Quit the revert. Git's operation state was cleared; the index and working tree were left unchanged.".into()
                    }
                },
            ),
        };
        let operation = async move {
            let result = match pending {
                PendingOperationControl::Abort(_) => {
                    service.abort_operation(&repository_id, revision).await
                }
                PendingOperationControl::Skip(_) => {
                    service.skip_operation(&repository_id, revision).await
                }
                PendingOperationControl::Quit(_) => {
                    service.quit_operation(&repository_id, revision).await
                }
            };
            result.map(|repository| WriteOutcome {
                repository,
                message: success_message,
                clear_commit_form: false,
                clear_branch_name: false,
                reset_history_selection: false,
            })
        };
        self.run_write(cx, pending_message, failure_message, operation);
    }

    fn request_commit(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let message = self.message_value.read(cx).trim().to_owned();
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let has_conflicts = repository.files.iter().any(|file| file.conflicted);
        let has_staged = repository
            .files
            .iter()
            .any(|file| file.staged && !file.conflicted);
        // The visual disabled state is not an action guard by itself. A click
        // on a disabled-looking element must not start a command or refresh.
        if repository.operation.is_some()
            || has_conflicts
            || (self.amend && repository.branch.unborn)
            || (!self.amend && !has_staged)
        {
            return;
        }
        if message.is_empty() {
            self.error = Some(UiError::local(
                "invalid_input",
                "commit message must not be empty",
                "Write a commit message, then try again.",
            ));
            self.status_message = "Enter a commit message before committing.".into();
            cx.notify();
            return;
        }
        let repository_id = repository.repository_id.clone();
        let revision = repository.revision;
        let amend = self.amend;
        let service = self.service.clone();
        let operation = async move {
            service
                .commit_changes(&repository_id, revision, &message, amend)
                .await
                .map(|result| {
                    let short_oid: String = result.commit_oid.chars().take(8).collect();
                    WriteOutcome {
                        repository: result.repository,
                        message: format!("Committed {short_oid}."),
                        clear_commit_form: true,
                        clear_branch_name: false,
                        reset_history_selection: false,
                    }
                })
        };
        self.run_write(
            cx,
            "Committing staged changes...".into(),
            "Could not commit staged changes".into(),
            operation,
        );
    }

    fn run_write<F>(
        &mut self,
        cx: &mut Context<Self>,
        pending: String,
        failure: String,
        operation: F,
    ) where
        F: Future<Output = Result<WriteOutcome, AppError>> + Send + 'static,
    {
        self.run_write_inner(cx, pending, failure, operation, false);
    }

    fn run_conflict_save_write<F>(
        &mut self,
        cx: &mut Context<Self>,
        pending: String,
        failure: String,
        operation: F,
    ) where
        F: Future<Output = Result<WriteOutcome, AppError>> + Send + 'static,
    {
        self.run_write_inner(cx, pending, failure, operation, true);
    }

    fn run_write_inner<F>(
        &mut self,
        cx: &mut Context<Self>,
        pending: String,
        failure: String,
        operation: F,
        allow_conflict_draft: bool,
    ) where
        F: Future<Output = Result<WriteOutcome, AppError>> + Send + 'static,
    {
        if self.working {
            return;
        }
        if !allow_conflict_draft
            && self.block_on_unsaved_conflict_draft("run another repository write", cx)
        {
            return;
        }
        self.working = true;
        self.writing = true;
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.pending_conflict_save = None;
        self.error = None;
        self.diff_error = None;
        self.status_message = pending;
        cx.notify();

        let join = self.runtime.spawn(operation);
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(outcome) => {
                    this.working = false;
                    this.writing = false;
                    this.error = None;
                    this.reset_conflict_editor_state(cx);
                    this.install_view(outcome.repository, cx);
                    if outcome.reset_history_selection {
                        this.selected_branch = None;
                        this.history.clear();
                    }
                    if outcome.clear_branch_name {
                        this.branch_name_value.update(cx, |value, cx| {
                            value.clear();
                            cx.notify();
                        });
                    }
                    this.status_message = outcome.message;
                    if outcome.clear_commit_form {
                        this.message_value.update(cx, |value, cx| {
                            value.clear();
                            cx.notify();
                        });
                        this.amend = false;
                    }
                    this.reload_workspace(cx);
                    cx.notify();
                }
                Err(error) => {
                    this.writing = false;
                    this.error = Some(error);
                    this.status_message =
                        format!("{failure}. Refreshing the real repository state; review it before trying again.");
                    // Keep `working` true while the fresh snapshot is read.
                    this.start_refresh(cx, true);
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Read-model loading. Generation counters discard stale responses.
    // ------------------------------------------------------------------

    fn install_view(&mut self, view: RepositoryView, cx: &mut Context<Self>) {
        let same_repository = self
            .repository
            .as_ref()
            .is_some_and(|repository| repository.repository_id == view.repository_id);
        self.view_generation = self.view_generation.wrapping_add(1);
        self.rebase_todo_editor = None;
        self.rebase_todo_loading = false;
        self.rebase_todo_generation = self.rebase_todo_generation.wrapping_add(1);
        self.pending_discard = None;
        self.pending_delete_branch = None;
        self.pending_operation_control = None;
        self.pending_operation_start = None;
        self.pending_conflict_side = None;
        self.selected_commit = None;
        self.selected_commit_range = None;
        self.cherry_pick_allow_empty = false;
        self.rebase_empty_mode = RebaseEmptyMode::Drop;

        let pause_message_seed = if view.operation == Some(RepositoryOperationView::Rebase) {
            view.rebase_pause.as_ref().and_then(|pause| {
                if !matches!(
                    pause.kind,
                    RebasePauseKindView::Reword
                        | RebasePauseKindView::Squash
                        | RebasePauseKindView::FixupMessage
                ) {
                    return None;
                }
                let target = pause
                    .commit_oid
                    .clone()
                    .or_else(|| pause.subject.clone())
                    .unwrap_or_else(|| "message-edit-pause".to_owned());
                let message = pause
                    .message
                    .clone()
                    .or_else(|| pause.subject.clone())
                    .unwrap_or_default();
                Some((target, message))
            })
        } else {
            None
        };
        if let Some((target, message)) = pause_message_seed {
            if self.reword_message_target.as_deref() != Some(target.as_str()) {
                self.reword_message_target = Some(target);
                self.reword_message_value.update(cx, |value, cx| {
                    *value = message;
                    cx.notify();
                });
            }
        } else {
            self.reword_message_target = None;
            if !self.reword_message_value.read(cx).is_empty() {
                self.reword_message_value.update(cx, |value, cx| {
                    value.clear();
                    cx.notify();
                });
            }
        }

        if !same_repository {
            self.selected_branch = None;
            self.selected_file = None;
            self.diff = None;
            self.conflict_show_combined_diff = false;
            self.diff_staged = None;
            self.branches.clear();
            self.history.clear();
        } else if let Some(path) = self.selected_file.clone() {
            if let Some(file) = view.files.iter().find(|file| file.path == path) {
                if !file.conflicted {
                    self.conflict_show_combined_diff = false;
                }
                let keep_side = self
                    .diff_staged
                    .is_some_and(|staged| if staged { file.staged } else { file.unstaged });
                if !keep_side {
                    self.diff_staged = if file.unstaged {
                        Some(false)
                    } else {
                        Some(true)
                    };
                }
            } else {
                self.selected_file = None;
                self.conflict_show_combined_diff = false;
                self.diff_staged = None;
            }
        }
        self.diff = None;
        self.conflict = None;
        self.diff_error = None;
        self.diff_loading = false;
        self.repository = Some(view);
    }

    fn reload_workspace(&mut self, cx: &mut Context<Self>) {
        if self.repository.is_none() {
            return;
        }
        self.load_branches(cx);
        self.load_history(cx);
        self.load_selected_diff(cx);
    }

    fn load_branches(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        let service = self.service.clone();
        let generation = self.branches_generation.wrapping_add(1);
        self.branches_generation = generation;
        self.branches_loading = true;

        let join = self
            .runtime
            .spawn(async move { service.list_branches(&repository_id).await });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if this.branches_generation != generation {
                    return;
                }
                this.branches_loading = false;
                match outcome {
                    Ok(branches) => this.branches = branches,
                    Err(error) => {
                        this.branches.clear();
                        this.error = Some(error);
                        this.status_message = "Could not load branches.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.repository.as_ref() else {
            return;
        };
        let repository_id = repository.repository_id.clone();
        let revision = self
            .selected_branch
            .clone()
            .unwrap_or_else(|| "HEAD".to_owned());
        let service = self.service.clone();
        let generation = self.history_generation.wrapping_add(1);
        self.history_generation = generation;
        self.history_loading = true;

        let join = self.runtime.spawn(async move {
            service
                .get_history(&repository_id, Some(revision.as_str()), None)
                .await
        });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if this.history_generation != generation {
                    return;
                }
                this.history_loading = false;
                match outcome {
                    Ok(history) => this.history = history,
                    Err(error) => {
                        this.history.clear();
                        this.error = Some(error);
                        this.status_message = "Could not load commit history.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_selected_diff(&mut self, cx: &mut Context<Self>) {
        self.selected_hunks.clear();
        self.selected_lines.clear();
        self.line_selection_anchor = None;
        self.line_selection_focus = None;
        self.diff_scroll_handle
            .set_offset(gpui::point(px(0.), px(0.)));
        let generation = self.diff_generation.wrapping_add(1);
        self.diff_generation = generation;
        let Some(repository) = self.repository.as_ref() else {
            self.diff_loading = false;
            return;
        };
        let repository_id = repository.repository_id.clone();
        let Some(path) = self.selected_file.clone() else {
            self.reset_conflict_editor_state(cx);
            self.diff = None;
            self.conflict = None;
            self.diff_error = None;
            self.diff_loading = false;
            return;
        };
        let Some(file) = repository.files.iter().find(|file| file.path == path) else {
            self.reset_conflict_editor_state(cx);
            self.selected_file = None;
            self.diff_staged = None;
            self.diff = None;
            self.conflict = None;
            self.diff_error = None;
            self.diff_loading = false;
            return;
        };
        let conflicted = file.conflicted;
        let staged = self.diff_staged.unwrap_or(!file.unstaged);
        self.diff_staged = if conflicted { None } else { Some(staged) };
        let old_path = file.original_path.clone();
        let service = self.service.clone();
        self.diff = None;
        self.conflict = None;
        self.diff_error = None;
        self.diff_loading = true;

        let join = self.runtime.spawn(async move {
            if conflicted {
                service
                    .get_conflict_details(&repository_id, &path)
                    .await
                    .map(SelectedContent::Conflict)
            } else {
                service
                    .get_file_diff(&repository_id, &path, old_path.as_deref(), staged)
                    .await
                    .map(SelectedContent::Diff)
            }
        });
        cx.spawn(async move |this, cx| {
            let outcome = match join.await {
                Ok(result) => result.map_err(UiError::from_app),
                Err(error) => Err(UiError::internal(format!(
                    "the repository worker stopped unexpectedly: {error}"
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if this.diff_generation != generation {
                    return;
                }
                this.diff_loading = false;
                match outcome {
                    Ok(SelectedContent::Diff(diff)) => {
                        this.reset_conflict_editor_state(cx);
                        this.diff = Some(diff);
                        this.conflict = None;
                        this.diff_error = None;
                    }
                    Ok(SelectedContent::Conflict(details)) => {
                        this.diff = None;
                        this.install_conflict_details(details, cx);
                        this.diff_error = None;
                    }
                    Err(error) => {
                        this.reset_conflict_editor_state(cx);
                        this.diff = None;
                        this.conflict = None;
                        this.diff_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn short_oid(oid: &str) -> String {
    oid.chars().take(8).collect()
}

fn first_parent_chain_from_newer_to_older(
    history: &[CommitSummaryView],
    newer_oid: &str,
    older_oid: &str,
) -> Result<Option<Vec<String>>, &'static str> {
    let mut current = newer_oid.to_owned();
    let mut chain = vec![current.clone()];
    for _ in 0..=history.len() {
        if current.as_str() == older_oid {
            chain.reverse();
            return Ok(Some(chain));
        }
        let Some(commit) = history.iter().find(|commit| commit.oid == current) else {
            return Ok(None);
        };
        if commit.parent_oids.len() > 1 {
            return Err(
                "the selection crosses a merge commit; Cherry-pick ranges require a non-merge first-parent chain",
            );
        }
        let Some(parent) = commit.parent_oids.first() else {
            return Ok(None);
        };
        current = parent.clone();
        chain.push(current.clone());
    }
    Ok(None)
}

fn linear_commit_chain_between(
    history: &[CommitSummaryView],
    first_oid: &str,
    second_oid: &str,
) -> Result<Option<Vec<String>>, &'static str> {
    if first_oid == second_oid {
        return Ok(Some(vec![first_oid.to_owned()]));
    }
    let forward = first_parent_chain_from_newer_to_older(history, first_oid, second_oid);
    if let Ok(Some(chain)) = &forward {
        return Ok(Some(chain.clone()));
    }
    let reverse = first_parent_chain_from_newer_to_older(history, second_oid, first_oid);
    if let Ok(Some(chain)) = &reverse {
        return Ok(Some(chain.clone()));
    }
    match (forward, reverse) {
        (Err(message), _) | (_, Err(message)) => Err(message),
        _ => Ok(None),
    }
}

fn operation_title(operation: RepositoryOperationView) -> &'static str {
    match operation {
        RepositoryOperationView::Merge => "Merge",
        RepositoryOperationView::Rebase => "Rebase",
        RepositoryOperationView::CherryPick => "Cherry-pick",
        RepositoryOperationView::Revert => "Revert",
    }
}

fn rebase_empty_mode_name(mode: RebaseEmptyMode) -> &'static str {
    match mode {
        RebaseEmptyMode::Drop => "Drop",
        RebaseEmptyMode::Keep => "Keep",
        RebaseEmptyMode::Stop => "Stop",
    }
}

fn rebase_empty_mode_label(mode: RebaseEmptyMode) -> &'static str {
    match mode {
        RebaseEmptyMode::Drop => "drop empty commits",
        RebaseEmptyMode::Keep => "keep empty commits",
        RebaseEmptyMode::Stop => "stop on an empty commit",
    }
}

fn rebase_empty_mode_description(mode: RebaseEmptyMode) -> &'static str {
    match mode {
        RebaseEmptyMode::Drop => "Drop commits that become empty.",
        RebaseEmptyMode::Keep => "Keep commits that become empty.",
        RebaseEmptyMode::Stop => "Stop when a commit becomes empty so you can keep or skip it.",
    }
}

fn rebase_empty_mode_confirmation(mode: RebaseEmptyMode) -> &'static str {
    match mode {
        RebaseEmptyMode::Drop => {
            "Commits that become empty will be dropped (--empty=drop). Clean cherry-picks are reapplied first so they are dropped by this mode too."
        }
        RebaseEmptyMode::Keep => {
            "Commits that become empty will be kept (--empty=keep). Clean cherry-picks are reapplied first so they are kept by this mode too."
        }
        RebaseEmptyMode::Stop => {
            "Git will stop when a commit becomes empty (--empty=stop), including clean cherry-picks; the operation banner then lets you keep or skip that empty commit."
        }
    }
}

fn rebase_todo_local_error(rows: &[RebaseTodoRow], cx: &App) -> Option<String> {
    if rows.is_empty() {
        return Some("There are no commits to replay in this interactive rebase plan.".into());
    }
    let mut has_preceding_commit = false;
    for (index, row) in rows.iter().enumerate() {
        if row.action.needs_exec_command() {
            let command = row.exec_command.read(cx).trim().to_owned();
            if command.is_empty() {
                return Some(format!(
                    "Exec at position {} needs a shell command.",
                    index + 1
                ));
            }
            if command.chars().any(|ch| matches!(ch, '\n' | '\r' | '\0')) {
                return Some(format!(
                    "Exec at position {} must be a single-line shell command.",
                    index + 1
                ));
            }
            has_preceding_commit = true;
            continue;
        }
        match row.action {
            RebaseTodoAction::Drop => {}
            RebaseTodoAction::Fixup
            | RebaseTodoAction::Squash
            | RebaseTodoAction::FixupWithMessage => {
                if !has_preceding_commit {
                    return Some(format!(
                        "{} at position {} must follow a commit that is kept, not dropped.",
                        row.action.label(),
                        index + 1
                    ));
                }
            }
            RebaseTodoAction::Pick
            | RebaseTodoAction::Reword
            | RebaseTodoAction::Edit
            | RebaseTodoAction::PickAndBreak => has_preceding_commit = true,
            RebaseTodoAction::PickAndExec => unreachable!("exec commands were validated above"),
        }
    }
    None
}

fn rebase_pause_allows_skip(kind: RebasePauseKindView) -> bool {
    !matches!(
        kind,
        RebasePauseKindView::Edit
            | RebasePauseKindView::Reword
            | RebasePauseKindView::Squash
            | RebasePauseKindView::FixupMessage
            | RebasePauseKindView::ExecFailed
            | RebasePauseKindView::Break
    )
}

fn rebase_pause_slug(kind: RebasePauseKindView) -> &'static str {
    match kind {
        RebasePauseKindView::Conflict => "conflict",
        RebasePauseKindView::Edit => "edit",
        RebasePauseKindView::Reword => "reword",
        RebasePauseKindView::Squash => "squash",
        RebasePauseKindView::FixupMessage => "fixup-message",
        RebasePauseKindView::ExecFailed => "exec-failed",
        RebasePauseKindView::Break => "break",
        RebasePauseKindView::EmptyCommit => "empty-commit",
        RebasePauseKindView::Other => "other",
    }
}

fn rebase_pause_chip(kind: RebasePauseKindView) -> Option<&'static str> {
    match kind {
        RebasePauseKindView::Conflict => None,
        RebasePauseKindView::Edit => Some("Paused for edit"),
        RebasePauseKindView::Reword => Some("Paused for reword"),
        RebasePauseKindView::Squash => Some("Paused for squash"),
        RebasePauseKindView::FixupMessage => Some("Paused for fixup message"),
        RebasePauseKindView::ExecFailed => Some("Exec command failed"),
        RebasePauseKindView::Break => Some("Paused at break"),
        RebasePauseKindView::EmptyCommit => Some("Empty commit stopped"),
        RebasePauseKindView::Other => None,
    }
}

fn conflict_stage_section(
    kind: ConflictStageViewKind,
    stage: Option<&ConflictStageView>,
) -> AnyElement {
    let (slug, heading) = match kind {
        ConflictStageViewKind::Base => ("base", "BASE (stage 1) - common ancestor"),
        ConflictStageViewKind::Ours => ("ours", "OURS (stage 2) - current side"),
        ConflictStageViewKind::Theirs => ("theirs", "THEIRS (stage 3) - incoming side"),
    };
    let section = div()
        .id(format!("conflict-stage-{slug}"))
        .debug_selector(move || format!("conflict-stage-{slug}"))
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL))
        .child(
            div()
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(ACCENT))
                .child(heading),
        );

    let Some(stage) = stage else {
        return section
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("Not present in the index for this path."),
            )
            .into_any_element();
    };

    let body: AnyElement = if stage.is_binary {
        div()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child("Binary content is not displayed.")
            .into_any_element()
    } else if let Some(text) = stage.text.as_deref() {
        if text.is_empty() {
            div()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child("(empty file)")
                .into_any_element()
        } else {
            let lines: Vec<AnyElement> = text
                .lines()
                .map(|line| {
                    div()
                        .whitespace_nowrap()
                        .font_family("Consolas")
                        .text_size(px(12.))
                        .text_color(rgb(0xc9d1d9))
                        .child(if line.is_empty() {
                            " ".to_owned()
                        } else {
                            line.to_owned()
                        })
                        .into_any_element()
                })
                .collect();
            div().flex().flex_col().children(lines).into_any_element()
        }
    } else {
        div()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child("Text is not valid UTF-8 and is not displayed.")
            .into_any_element()
    };

    section.child(body).into_any_element()
}

fn combined_diff_line_colors(prefix: &str) -> (u32, u32) {
    if prefix.starts_with('\\') {
        return (MUTED, PANEL);
    }
    let has_addition = prefix.contains('+');
    let has_deletion = prefix.contains('-');
    if has_addition && has_deletion {
        (0xd2a8ff, 0x2d2438)
    } else if has_addition {
        (0xaff5b4, 0x102b1c)
    } else if has_deletion {
        (0xffdcd7, 0x37171c)
    } else {
        (0xc9d1d9, PANEL)
    }
}

fn change_kind_label(kind: &FileChangeKindView) -> &'static str {
    match kind {
        FileChangeKindView::Added => "added",
        FileChangeKindView::Modified => "modified",
        FileChangeKindView::Deleted => "deleted",
        FileChangeKindView::Renamed => "renamed",
        FileChangeKindView::Copied => "copied",
        FileChangeKindView::TypeChanged => "type changed",
        FileChangeKindView::Untracked => "untracked",
        FileChangeKindView::Conflicted => "conflicted",
        FileChangeKindView::Unknown => "unknown",
    }
}

fn change_kind_color(kind: &FileChangeKindView) -> u32 {
    match kind {
        FileChangeKindView::Added | FileChangeKindView::Untracked => GREEN,
        FileChangeKindView::Deleted | FileChangeKindView::Conflicted => RED,
        FileChangeKindView::Renamed | FileChangeKindView::Copied => 0xbc8cff,
        FileChangeKindView::Modified | FileChangeKindView::TypeChanged => ACCENT,
        FileChangeKindView::Unknown => MUTED,
    }
}

fn commit_hint(staged: usize, conflicts: usize, amend: bool, unborn: bool) -> String {
    if conflicts > 0 {
        format!("{conflicts} conflicted file(s) must be resolved before committing.")
    } else if amend && unborn {
        "The first commit cannot be amended.".into()
    } else if amend {
        if staged > 0 {
            format!("{staged} staged file(s); this will replace the last commit.")
        } else {
            "Rewriting the last commit message.".into()
        }
    } else if staged > 0 {
        format!("{staged} staged file(s) ready to commit.")
    } else {
        "Stage files before committing.".into()
    }
}

fn diff_mode_button(
    label: &'static str,
    side: bool,
    active: bool,
    enabled: bool,
    focus: &FocusHandle,
    cx: &mut Context<DesktopApp>,
) -> AnyElement {
    div()
        .id(("diff-mode", if side { 1usize } else { 0usize }))
        .debug_selector(move || format!("diff-mode-{}", if side { "staged" } else { "unstaged" }))
        .px_3()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { ACCENT_DARK } else { PANEL_ALT }))
        .text_size(px(11.))
        .text_color(rgb(if active { 0xffffff } else { MUTED }))
        .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
        .on_click(cx.listener(move |this, _, _, cx| this.set_diff_mode(side, cx)))
        .action_focus(focus, gpui::Role::Tab, format!("{label} diff"))
        .aria_selected(active)
        .when(!enabled, |element| {
            element.aria_description(t("topbar.disabled_operation"))
        })
        .child(label)
        .into_any_element()
}

fn conflict_mode_button(
    label: &'static str,
    combined: bool,
    active: bool,
    enabled: bool,
    focus: &FocusHandle,
    cx: &mut Context<DesktopApp>,
) -> AnyElement {
    div()
        .id(("conflict-mode", if combined { 1usize } else { 0usize }))
        .debug_selector(move || {
            format!(
                "conflict-mode-{}",
                if combined { "combined" } else { "stages" }
            )
        })
        .px_3()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { ACCENT_DARK } else { PANEL_ALT }))
        .text_size(px(11.))
        .text_color(rgb(if active { 0xffffff } else { MUTED }))
        .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
        .on_click(cx.listener(move |this, _, _, cx| this.set_conflict_view_mode(combined, cx)))
        .action_focus(focus, gpui::Role::Tab, format!("{label} view"))
        .aria_selected(active)
        .when(!enabled, |element| {
            element.aria_description(t("topbar.disabled_operation"))
        })
        .child(label)
        .into_any_element()
}

fn take_conflict_side_button(
    label: &'static str,
    stage: ConflictStageViewKind,
    path: String,
    enabled: bool,
    focus: &FocusHandle,
    cx: &mut Context<DesktopApp>,
) -> AnyElement {
    let slug = stage.label();
    div()
        .id(format!("take-{slug}-button"))
        .debug_selector(move || format!("take-{slug}-button"))
        .flex_none()
        .px_3()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(0x7a5a2f))
        .bg(rgb(0x2a2214))
        .text_size(px(11.))
        .text_color(rgb(if enabled { AMBER } else { MUTED }))
        .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.request_take_conflict_side_confirmation(path.clone(), stage, cx)
        }))
        .action_focus(focus, gpui::Role::Button, label)
        .when(!enabled, |element| {
            element.aria_description(
                "Disabled: save or discard the conflict editor draft first, or wait for the current repository operation to finish.",
            )
        })
        .child(label)
        .into_any_element()
}

fn render_conflict_editor_unavailable(details: &ConflictDetailsView) -> AnyElement {
    let message = if details.worktree_present && details.worktree_is_binary {
        "The working-tree conflict file is binary. The in-app text editor is unavailable; use Stages to inspect the conflict or resolve it with an external tool."
    } else {
        "The working-tree conflict file is not valid UTF-8. The in-app text editor is unavailable; use Stages to inspect the conflict or resolve it with an external tool."
    };
    div()
        .id("conflict-editor-unavailable")
        .debug_selector(|| "conflict-editor-unavailable".into())
        .p_3()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL_ALT))
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .whitespace_normal()
        .child(message)
        .into_any_element()
}

fn panel_style() -> gpui::Div {
    div()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(BORDER))
        .rounded(px(10.))
        .overflow_hidden()
}

fn muted_label(label: &'static str) -> gpui::Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(label)
}

impl DesktopApp {
    // ------------------------------------------------------------------
    // GPUI rendering.
    // ------------------------------------------------------------------

    fn render_top_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path_editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.path_value.clone(),
                true,
                t("topbar.path_placeholder"),
                window,
                cx,
            )
        });
        let path_focus = path_editor.read(cx).focus_handle.clone();
        let path_focused = path_focus.is_focused(window);
        let path_input = div()
            .id("repository-path-input")
            .debug_selector(|| "repository-path-input".into())
            .key_context("TextInput")
            .track_focus(&path_focus)
            .role(gpui::Role::TextInput)
            .aria_label(t("topbar.repository_path"))
            .map(standard_actions(path_editor.clone()))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.open_repository(cx)))
            .flex_1()
            .min_w(px(140.))
            .h(px(36.))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if path_focused { ACCENT } else { BORDER }))
            .bg(rgb(INPUT_BG))
            .cursor(CursorStyle::IBeam)
            .line_height(px(20.))
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child(path_editor.cached(StyleRefinement::default().size_full()));

        let open_enabled = !self.working && !self.repository_picker_open;
        let open_disabled_reason = if self.repository_picker_open {
            t("topbar.disabled_chooser_pending")
        } else {
            t("topbar.disabled_operation")
        };
        let open_focus = self.action_focus("action:open-repository", cx);
        let open_button = div()
            .id("open-repository")
            .debug_selector(|| "open-repository".into())
            .flex_none()
            .h(px(36.))
            .px_4()
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(rgb(if open_enabled { ACCENT_DARK } else { 0x1b2a3f }))
            .text_color(rgb(if open_enabled { 0xffffff } else { MUTED }))
            .when(open_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.open_repository(cx)))
            .action_focus(&open_focus, gpui::Role::Button, t("topbar.open_repository"))
            .when(!open_enabled, |element| {
                element.aria_description(open_disabled_reason)
            })
            .child(t("common.open"));

        let refresh_enabled =
            !self.working && !self.repository_picker_open && self.repository.is_some();
        let refresh_focus = self.action_focus("action:refresh-repository", cx);
        let refresh_disabled_reason = if self.repository.is_none() {
            t("topbar.disabled_open_first")
        } else if self.repository_picker_open {
            t("topbar.disabled_chooser_pending")
        } else {
            t("topbar.disabled_operation")
        };
        let refresh_button = div()
            .id("refresh-repository")
            .debug_selector(|| "refresh-repository".into())
            .flex_none()
            .h(px(36.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .text_color(rgb(if refresh_enabled { TEXT } else { MUTED }))
            .when(refresh_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.refresh_repository(cx)))
            .action_focus(
                &refresh_focus,
                gpui::Role::Button,
                t("topbar.refresh_repository"),
            )
            .when(!refresh_enabled, |element| {
                element.aria_description(refresh_disabled_reason)
            })
            .child(t("common.refresh"));

        let browse_enabled = !self.working && !self.repository_picker_open;
        let browse_focus = self.action_focus("action:browse-repository", cx);
        let browse_disabled_reason = if self.repository_picker_open {
            t("topbar.disabled_chooser_open")
        } else {
            t("topbar.disabled_operation")
        };
        let browse_button = div()
            .id("browse-repository")
            .debug_selector(|| "browse-repository".into())
            .flex_none()
            .h(px(36.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .text_color(rgb(if browse_enabled { TEXT } else { MUTED }))
            .when(browse_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.browse_for_repository_folder(cx)))
            .action_focus(
                &browse_focus,
                gpui::Role::Button,
                t("topbar.browse_repository"),
            )
            .when(!browse_enabled, |element| {
                element.aria_description(browse_disabled_reason)
            })
            .child(t("topbar.browse"));

        let switcher_enabled = !self.working && !self.repository_picker_open;
        let switcher_open = self.repository_switcher_open;
        let switcher_focus = self.action_focus_with_index("action:repository-switcher", cx, -2);
        let switcher_description = if self.repository_picker_open {
            t("topbar.disabled_chooser_pending")
        } else {
            t("topbar.disabled_operation")
        };
        let mut repository_switcher = div()
            .id("repository-switcher")
            .debug_selector(|| "repository-switcher".into())
            .relative()
            .flex_none()
            .key_context("RepositorySwitcher")
            .on_action(cx.listener(|this, _: &CloseRepositorySwitcher, _, cx| {
                this.close_repository_switcher(cx)
            }))
            .child(
                div()
                    .id("repository-switcher-trigger")
                    .debug_selector(|| "repository-switcher-trigger".into())
                    .h(px(30.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(if switcher_open { ACCENT } else { BORDER }))
                    .bg(rgb(if switcher_open { 0x16283f } else { PANEL_ALT }))
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(if switcher_enabled { TEXT } else { MUTED }))
                    .when(switcher_enabled, |element| {
                        element.cursor(CursorStyle::PointingHand)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_repository_switcher(cx)))
                    .action_focus(
                        &switcher_focus,
                        gpui::Role::Button,
                        t("topbar.choose_repository"),
                    )
                    .aria_expanded(switcher_open)
                    .when(!switcher_enabled, |element| {
                        element.aria_description(switcher_description)
                    })
                    .child(t("topbar.repository"))
                    .child(div().text_size(px(9.)).child(if switcher_open {
                        "▴"
                    } else {
                        "▾"
                    })),
            );
        if switcher_open {
            repository_switcher = repository_switcher
                .child(deferred(self.render_repository_switcher_menu(cx)).with_priority(10));
        }

        div()
            .flex_none()
            .h(px(62.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(0x0b1118))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(34.))
                            .rounded(px(9.))
                            .bg(rgb(ACCENT_DARK))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .child("DR"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("Desktop Rust"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(MUTED))
                                    .child(t("topbar.subtitle")),
                            ),
                    ),
            )
            .child(div().flex_none().w(px(1.)).h(px(28.)).bg(rgb(BORDER)))
            .child(repository_switcher)
            .child(path_input)
            .child(open_button)
            .child(refresh_button)
            .child(browse_button)
            .into_any_element()
    }

    fn render_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(view) = self.repository.as_ref() else {
            return self.render_welcome(window, cx);
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .gap_3()
            .p_3()
            .child(self.render_sidebar(view, window, cx))
            .child(self.render_center(view, cx))
            .child(self.render_right(view, window, cx))
            .into_any_element()
    }

    fn render_rebase_todo_editor(
        &self,
        editor: &RebaseTodoEditorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self
            .repository
            .as_ref()
            .and_then(|repository| repository.branch.head.clone())
            .unwrap_or_else(|| "the current branch".to_owned());
        let enabled = !self.working && !self.rebase_todo_loading;
        let can_start = enabled && !editor.rows.is_empty();
        let mut rows: Vec<AnyElement> = Vec::with_capacity(editor.rows.len());
        for (index, row) in editor.rows.iter().enumerate() {
            let action = row.action;
            let (action_color, action_bg, action_border) = match action {
                RebaseTodoAction::Pick => (GREEN, 0x102b1c, 0x245a34),
                RebaseTodoAction::Reword => (ACCENT, 0x13233a, ACCENT),
                RebaseTodoAction::Edit => (AMBER, 0x2a2214, 0x7a5a2f),
                RebaseTodoAction::Squash => (0xc9a6ff, 0x241b36, 0x6e55a0),
                RebaseTodoAction::Drop => (RED, 0x2a1518, 0x5b2a2f),
                RebaseTodoAction::Fixup => (0xc9d1d9, 0x1c2430, BORDER),
                RebaseTodoAction::FixupWithMessage => (0xa9c4dc, 0x1b2a35, 0x45627a),
                RebaseTodoAction::PickAndBreak => (0x7cc7ff, 0x132a33, 0x2f6f80),
                RebaseTodoAction::PickAndExec => (0xffb86c, 0x2d2118, 0x76512c),
            };
            let action_id = format!("rebase-todo-action-{index}");
            let action_debug = action_id.clone();
            let up_id = format!("rebase-todo-up-{index}");
            let up_debug = up_id.clone();
            let down_id = format!("rebase-todo-down-{index}");
            let down_debug = down_id.clone();
            let can_up = enabled && index > 0;
            let can_down = enabled && index + 1 < editor.rows.len();
            let commit_short = short_oid(&row.commit_oid);
            let action_focus = self.action_focus(&format!("rebase-action:{index}"), cx);
            let up_focus = self.action_focus(&format!("rebase-up:{index}"), cx);
            let down_focus = self.action_focus(&format!("rebase-down:{index}"), cx);
            let row_bg = if action == RebaseTodoAction::Drop {
                0x141a22
            } else {
                PANEL
            };
            let exec_editor = if action.needs_exec_command() {
                Some(window.use_keyed_state(
                    ElementId::Name(
                        format!("rebase-todo-exec-{}-{}", editor.plan_id, row.commit_oid).into(),
                    ),
                    cx,
                    |window, cx| {
                        Editor::over(
                            row.exec_command.clone(),
                            true,
                            "Shell command (run by Git after this commit)",
                            window,
                            cx,
                        )
                    },
                ))
            } else {
                None
            };
            let mut subject_column = div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(rgb(if action == RebaseTodoAction::Drop {
                            MUTED
                        } else {
                            TEXT
                        }))
                        .child(row.subject.clone()),
                )
                .child(
                    div()
                        .text_size(px(9.))
                        .text_color(rgb(MUTED))
                        .child(short_oid(&row.commit_oid)),
                );
            if let Some(exec_editor) = exec_editor {
                let focus_handle = exec_editor.read(cx).focus_handle.clone();
                let focused = focus_handle.is_focused(window);
                let input_id = format!("rebase-todo-exec-input-{index}");
                let input_debug = input_id.clone();
                subject_column = subject_column.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(9.))
                                .text_color(rgb(MUTED))
                                .whitespace_normal()
                                .child("SHELL COMMAND (run after this commit via Git's shell)"),
                        )
                        .child(
                            div()
                                .id(input_id)
                                .debug_selector(move || input_debug.clone())
                                .key_context("TextInput")
                                .track_focus(&focus_handle)
                                .role(gpui::Role::TextInput)
                                .aria_label("Shell command")
                                .map(standard_actions(exec_editor.clone()))
                                .w_full()
                                .h(px(28.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(if focused { ACCENT } else { BORDER }))
                                .bg(rgb(INPUT_BG))
                                .cursor(CursorStyle::IBeam)
                                .line_height(px(18.))
                                .text_size(px(12.))
                                .text_color(rgb(TEXT))
                                .child(exec_editor.cached(StyleRefinement::default().size_full())),
                        ),
                );
            }
            rows.push(
                div()
                    .id(("rebase-todo-row", index))
                    .debug_selector(move || format!("rebase-todo-row-{index}"))
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(row_bg))
                    .child(
                        div()
                            .w(px(22.))
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .id(action_id)
                            .debug_selector(move || action_debug.clone())
                            .flex_none()
                            .w(px(68.))
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(action_border))
                            .bg(rgb(action_bg))
                            .text_size(px(10.))
                            .text_color(rgb(action_color))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cycle_rebase_todo_action(index, cx);
                            }))
                            .action_focus(
                                &action_focus,
                                gpui::Role::Button,
                                format!(
                                    "Change rebase action for {commit_short}: currently {}",
                                    action.label()
                                ),
                            )
                            .when(!enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(action.label()),
                    )
                    .child(subject_column)
                    .child(
                        div()
                            .id(up_id)
                            .debug_selector(move || up_debug.clone())
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(if can_up { PANEL_ALT } else { PANEL }))
                            .text_size(px(10.))
                            .text_color(rgb(if can_up { TEXT } else { MUTED }))
                            .when(can_up, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.move_rebase_todo_row(index, -1, cx);
                            }))
                            .action_focus(
                                &up_focus,
                                gpui::Role::Button,
                                format!("Move commit {commit_short} up"),
                            )
                            .when(!can_up, |element| {
                                element.aria_description(if enabled {
                                    "Disabled: already the first commit in the plan."
                                } else {
                                    t("topbar.disabled_operation")
                                })
                            })
                            .child("Up"),
                    )
                    .child(
                        div()
                            .id(down_id)
                            .debug_selector(move || down_debug.clone())
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(if can_down { PANEL_ALT } else { PANEL }))
                            .text_size(px(10.))
                            .text_color(rgb(if can_down { TEXT } else { MUTED }))
                            .when(can_down, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.move_rebase_todo_row(index, 1, cx);
                            }))
                            .action_focus(
                                &down_focus,
                                gpui::Role::Button,
                                format!("Move commit {commit_short} down"),
                            )
                            .when(!can_down, |element| {
                                element.aria_description(if enabled {
                                    "Disabled: already the last commit in the plan."
                                } else {
                                    t("topbar.disabled_operation")
                                })
                            })
                            .child("Down"),
                    )
                    .into_any_element(),
            );
        }
        let list: AnyElement = if rows.is_empty() {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_color(rgb(TEXT))
                        .child("No commits to replay onto the selected target."),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("The current branch is already based on this target, or there are no pending commits."),
                )
                .into_any_element()
        } else {
            div()
                .id("rebase-todo-scroll")
                .debug_selector(|| "rebase-todo-scroll".into())
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .border_1()
                .border_color(rgb(BORDER))
                .rounded(px(8.))
                .child(div().flex().flex_col().children(rows))
                .into_any_element()
        };

        let cancel_focus = self.action_focus("action:rebase-todo-cancel", cx);
        let start_focus = self.action_focus("action:rebase-todo-start", cx);
        div()
            .id("rebase-todo-editor")
            .debug_selector(|| "rebase-todo-editor".into())
            .flex_1()
            .min_h(px(0.))
            .p_3()
            .flex()
            .flex_col()
            .child(
                panel_style()
                    .flex_1()
                    .min_h(px(0.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .min_w(px(0.))
                                    .child(muted_label("INTERACTIVE REBASE"))
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(format!(
                                                "{current} → {}",
                                                editor.target_name
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(MUTED))
                                            .child(format!(
                                                "{} pending commit(s) · empty-commit mode: {}",
                                                editor.rows.len(),
                                                rebase_empty_mode_label(self.rebase_empty_mode)
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px_3()
                                    .py_1()
                                    .rounded(px(999.))
                                    .border_1()
                                    .border_color(rgb(0x7a5a2f))
                                    .bg(rgb(0x2a2214))
                                    .text_size(px(10.))
                                    .text_color(rgb(AMBER))
                                    .child("REWRITES HISTORY"),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(rgb(0xc9d1d9))
                            .whitespace_normal()
                            .child("Actions: Pick replays a commit · Reword replays then asks for a new message in the rebase banner · Edit stops after replaying so you can edit and amend with Git or your own editor, then Continue · Squash folds into the previous commit and asks for a combined message · Fixup folds into the previous commit and discards its message · Fixup -c folds into the previous commit and asks for its message to be edited · Drop omits it · Break replays the commit then pauses before the next instruction · Exec replays the commit then runs the shell command below using Git's shell. Click an action badge to cycle it; Up/Down reorders."),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child("Reword, Squash, and Fixup -c pause for the message editor in the rebase banner; Break pauses after replaying the selected commit so you can inspect before Continue. Exec runs the command only when you start, with your user permissions through Git's shell; commands must be non-empty single lines. Start applies the plan with the selected empty-commit mode; Cancel leaves HEAD, the index, and the worktree unchanged."),
                    )
                    .child(list)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .whitespace_normal()
                                    .child(if editor.rows.is_empty() {
                                        "This branch has no commits to replay onto the selected target."
                                    } else {
                                        "Nothing runs until you start. Use Up/Down to change the replay order, or cycle an action badge."
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("rebase-todo-cancel-button")
                                            .debug_selector(|| "rebase-todo-cancel-button".into())
                                            .flex_none()
                                            .px_3()
                                            .py_1()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(BORDER))
                                            .bg(rgb(PANEL_ALT))
                                            .text_size(px(11.))
                                            .text_color(rgb(TEXT))
                                            .when(enabled, |element| {
                                                element.cursor(CursorStyle::PointingHand)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_rebase_todo(cx);
                                            }))
                                            .action_focus(
                                                &cancel_focus,
                                                gpui::Role::Button,
                                                "Cancel interactive rebase",
                                            )
                                            .when(!enabled, |element| {
                                                element.aria_description(
                                                    t("topbar.disabled_operation"),
                                                )
                                            })
                                            .child(t("common.cancel")),
                                    )
                                    .child(
                                        div()
                                            .id("rebase-todo-start-button")
                                            .debug_selector(|| "rebase-todo-start-button".into())
                                            .flex_none()
                                            .px_3()
                                            .py_1()
                                            .rounded(px(6.))
                                            .bg(rgb(if can_start { ACCENT_DARK } else { 0x1b2a3f }))
                                            .text_size(px(11.))
                                            .text_color(rgb(if can_start { 0xffffff } else { MUTED }))
                                            .when(can_start, |element| {
                                                element.cursor(CursorStyle::PointingHand)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.request_start_rebase_todo(cx);
                                            }))
                                            .action_focus(
                                                &start_focus,
                                                gpui::Role::Button,
                                                "Start interactive rebase",
                                            )
                                            .when(!can_start, |element| {
                                                element.aria_description(if enabled {
                                                    "Disabled: the plan has no commits to replay."
                                                } else {
                                                    t("topbar.disabled_operation")
                                                })
                                            })
                                            .child("Start interactive rebase"),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_welcome(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                panel_style()
                    .w(px(660.))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(t("welcome.title")),
                    )
                    .child(div().text_color(rgb(MUTED)).child(t("welcome.body")))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.feature_tag(t("welcome.tag_status")))
                            .child(self.feature_tag(t("welcome.tag_branches")))
                            .child(self.feature_tag(t("welcome.tag_diff")))
                            .child(self.feature_tag(t("welcome.tag_commit"))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(t("welcome.no_webview")),
                    ),
            );
        if !self.recent_repositories.is_empty() {
            panel = panel.child(self.render_recent_repositories(window, cx));
        }
        if self.registry.is_some() {
            panel = panel.child(self.render_registry_backups(cx));
        }
        panel.into_any_element()
    }

    /// The dropdown opened from the top-bar REPOSITORY button. It lists saved
    /// repositories in registry order; choosing a row reuses the same open flow
    /// as the welcome page's recent list.
    fn render_repository_switcher_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::with_capacity(self.recent_repositories.len().max(1));
        if self.recent_repositories.is_empty() {
            rows.push(
                div()
                    .px_2()
                    .py_2()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(t("switcher.empty"))
                    .into_any_element(),
            );
        } else {
            for record in &self.recent_repositories {
                let id = record.id;
                let id_key = id.as_i64() as usize;
                let title = recent_repository_title(record);
                let path_label = record.path.to_string_lossy().into_owned();
                let unavailable = !record.path.is_dir();
                let disabled = self.working;
                let label = tf(
                    "switcher.item",
                    &[("title", title.as_str()), ("path", path_label.as_str())],
                );
                let description = if disabled {
                    t("topbar.disabled_operation")
                } else if unavailable {
                    t("switcher.unavailable")
                } else {
                    ""
                };
                let focus =
                    self.action_focus_with_index(&repository_switcher_item_focus_key(id), cx, -1);
                rows.push(
                    div()
                        .id(("repository-switcher-item", id_key))
                        .debug_selector(move || format!("repository-switcher-item-{}", id.as_i64()))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(rgb(if unavailable { 0x5b2a2f } else { BORDER }))
                        .bg(rgb(PANEL_ALT))
                        .when(!disabled && !unavailable, |element| {
                            element.cursor(CursorStyle::PointingHand)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_recent_repository(id, window, cx)
                        }))
                        .action_focus(&focus, gpui::Role::Button, label)
                        .when(!description.is_empty(), |element| {
                            element.aria_description(description)
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(if unavailable || disabled {
                                            MUTED
                                        } else {
                                            TEXT
                                        }))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(MUTED))
                                        .child(path_label),
                                )
                                .when(unavailable, |element| {
                                    element.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(RED))
                                            .child(t("switcher.folder_missing")),
                                    )
                                }),
                        )
                        .into_any_element(),
                );
            }
        }
        div()
            .id("repository-switcher-menu")
            .debug_selector(|| "repository-switcher-menu".into())
            .absolute()
            .top(px(38.))
            .left(px(0.))
            .w(px(460.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .occlude()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .role(gpui::Role::List)
            .aria_label(t("switcher.menu_label"))
            .children(rows)
            .into_any_element()
    }

    fn render_recent_repositories(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let alias_editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.alias_value.clone(),
                true,
                t("recent.alias_placeholder"),
                window,
                cx,
            )
        });
        let alias_focus = alias_editor.read(cx).focus_handle.clone();
        *self.alias_editor_focus.borrow_mut() = Some(alias_focus.clone());
        let alias_target = self.alias_editor_target.and_then(|id| {
            self.recent_repositories
                .iter()
                .find(|record| record.id == id)
                .cloned()
        });
        let mut rows = Vec::with_capacity(self.recent_repositories.len());
        let alias_focused = alias_focus.is_focused(window);
        let alias_panel = alias_target.as_ref().map(|record| {
            let id = record.id;
            let id_key = id.as_i64() as usize;
            let title = recent_repository_title(record);
            let path_label = record.path.to_string_lossy().into_owned();
            let save_label = tf("recent.save_alias_label", &[("path", path_label.as_str())]);
            let cancel_label = tf(
                "recent.cancel_alias_label",
                &[("path", path_label.as_str())],
            );
            let save_focus = self.action_focus(&repository_alias_save_focus_key(id), cx);
            let cancel_focus = self.action_focus(&repository_alias_cancel_focus_key(id), cx);

            let alias_input =
                div()
                    .id("repository-alias-input")
                    .debug_selector(|| "repository-alias-input".into())
                    .key_context("TextInput")
                    .track_focus(&alias_focus)
                    .role(gpui::Role::TextInput)
                    .aria_label(t("recent.alias_label"))
                    .aria_description(t("recent.alias_description"))
                    .map(standard_actions(alias_editor.clone()))
                    .on_action(cx.listener(|this, _: &Enter, window, cx| {
                        this.save_repository_alias(window, cx)
                    }))
                    .flex_1()
                    .min_w(px(160.))
                    .h(px(36.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(if alias_focused { ACCENT } else { BORDER }))
                    .bg(rgb(INPUT_BG))
                    .cursor(CursorStyle::IBeam)
                    .line_height(px(20.))
                    .text_size(px(13.))
                    .text_color(rgb(TEXT))
                    .child(alias_editor.cached(StyleRefinement::default().size_full()));

            let save_button = div()
                .id(("alias-save", id_key))
                .debug_selector(move || format!("alias-save-{}", id.as_i64()))
                .flex_none()
                .h(px(36.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(rgb(ACCENT_DARK))
                .text_size(px(12.))
                .text_color(rgb(0xffffff))
                .cursor(CursorStyle::PointingHand)
                .on_click(cx.listener(|this, _, window, cx| this.save_repository_alias(window, cx)))
                .action_focus(&save_focus, gpui::Role::Button, save_label)
                .child(t("recent.save_alias"));

            let cancel_button =
                div()
                    .id(("alias-cancel", id_key))
                    .debug_selector(move || format!("alias-cancel-{}", id.as_i64()))
                    .flex_none()
                    .h(px(36.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .text_size(px(12.))
                    .text_color(rgb(TEXT))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_repository_alias_edit(window, cx)
                    }))
                    .action_focus(&cancel_focus, gpui::Role::Button, cancel_label)
                    .child(t("recent.cancel_alias"));

            div()
                .id("repository-alias-editor")
                .debug_selector(|| "repository-alias-editor".into())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(ACCENT))
                .bg(rgb(PANEL_ALT))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(ACCENT))
                        .child(tf("recent.display_name", &[("title", title.as_str())])),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(tf("recent.alias_hint", &[("path", path_label.as_str())])),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(alias_input)
                        .child(save_button)
                        .child(cancel_button),
                )
                .into_any_element()
        });
        for record in &self.recent_repositories {
            let id = record.id;
            let id_key = id.as_i64() as usize;
            let title = recent_repository_title(record);
            let path_label = record.path.to_string_lossy().into_owned();
            let unavailable = !record.path.is_dir();
            let open_label = tf("recent.open_label", &[("path", path_label.as_str())]);
            let remove_label = tf("recent.remove_label", &[("path", path_label.as_str())]);
            let open_focus = self.action_focus(&recent_repository_open_focus_key(id), cx);
            let remove_focus = self.action_focus(&recent_repository_remove_focus_key(id), cx);
            let open_description = if self.working {
                t("topbar.disabled_operation")
            } else if unavailable {
                t("switcher.unavailable")
            } else {
                ""
            };
            let remove_description = if self.working {
                t("topbar.disabled_operation")
            } else {
                ""
            };
            let rename_label = tf("recent.rename_label", &[("path", path_label.as_str())]);
            let rename_description = if self.working {
                t("topbar.disabled_operation")
            } else {
                ""
            };
            let rename_focus = self.action_focus(&recent_repository_rename_focus_key(id), cx);

            let open_button = div()
                .id(("recent-open", id_key))
                .debug_selector(move || format!("recent-open-{}", id.as_i64()))
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(if unavailable { BORDER } else { ACCENT }))
                .bg(rgb(if unavailable { PANEL } else { 0x16283f }))
                .text_size(px(12.))
                .text_color(rgb(if unavailable { MUTED } else { TEXT }))
                .when(!unavailable && !self.working, |element| {
                    element.cursor(CursorStyle::PointingHand)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_recent_repository(id, window, cx)
                }))
                .action_focus(&open_focus, gpui::Role::Button, open_label)
                .when(!open_description.is_empty(), |element| {
                    element.aria_description(open_description)
                })
                .child(t("common.open"));

            let remove_button = div()
                .id(("recent-remove", id_key))
                .debug_selector(move || format!("recent-remove-{}", id.as_i64()))
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(PANEL))
                .text_size(px(12.))
                .text_color(rgb(if self.working { MUTED } else { TEXT }))
                .when(!self.working, |element| {
                    element.cursor(CursorStyle::PointingHand)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.forget_recent_repository(id, window, cx)
                }))
                .action_focus(&remove_focus, gpui::Role::Button, remove_label)
                .when(!remove_description.is_empty(), |element| {
                    element.aria_description(remove_description)
                })
                .child(t("common.remove"));

            let rename_button = (self.alias_editor_target != Some(id)).then(|| {
                div()
                    .id(("recent-rename", id_key))
                    .debug_selector(move || format!("recent-rename-{}", id.as_i64()))
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .text_size(px(12.))
                    .text_color(rgb(if self.working { MUTED } else { TEXT }))
                    .when(!self.working, |element| {
                        element.cursor(CursorStyle::PointingHand)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_editing_repository_alias(id, window, cx)
                    }))
                    .action_focus(&rename_focus, gpui::Role::Button, rename_label)
                    .when(!rename_description.is_empty(), |element| {
                        element.aria_description(rename_description)
                    })
                    .child(t("common.rename"))
                    .into_any_element()
            });

            rows.push(
                div()
                    .id(("recent-repository-row", id_key))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(if unavailable { 0x5b2a2f } else { BORDER }))
                    .bg(rgb(PANEL_ALT))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(if unavailable { MUTED } else { TEXT }))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child(path_label),
                            )
                            .when(unavailable, |element| {
                                element.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(RED))
                                        .child(t("switcher.folder_missing")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap_2()
                            .child(open_button)
                            .when_some(rename_button, |element, button| element.child(button))
                            .child(remove_button),
                    )
                    .into_any_element(),
            );
        }
        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted_label(t("recent.heading")));
        if let Some(panel) = alias_panel {
            section = section.child(panel);
        }
        section
            .child(
                div()
                    .id("recent-repositories-list")
                    .debug_selector(|| "recent-repositories-list".into())
                    .role(gpui::Role::List)
                    .aria_label(t("recent.list_label"))
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_registry_backups(&self, cx: &mut Context<Self>) -> AnyElement {
        let disabled_reason = if self.working {
            Some(t("topbar.disabled_operation"))
        } else if self.repository_picker_open {
            Some(t("topbar.disabled_chooser_pending"))
        } else if self.registry_backup_dialog_open {
            Some(t("topbar.disabled_backup_dialog"))
        } else if self.pending_registry_restore.is_some() {
            Some(t("topbar.disabled_restore_pending"))
        } else {
            None
        };
        let actions_enabled = disabled_reason.is_none();
        let backup_focus = self.action_focus("action:backup-registry", cx);
        let restore_focus = self.action_focus("action:restore-registry-backup", cx);

        let backup_button = div()
            .id("backup-registry-button")
            .debug_selector(|| "backup-registry-button".into())
            .flex_none()
            .h(px(34.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .text_size(px(12.))
            .text_color(rgb(if actions_enabled { TEXT } else { MUTED }))
            .when(actions_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.backup_registry_to_file(cx)))
            .action_focus(&backup_focus, gpui::Role::Button, t("backup.save_label"))
            .when(!actions_enabled, |element| {
                element.aria_description(disabled_reason.unwrap_or(""))
            })
            .child(t("backup.save"));

        let restore_button = div()
            .id("restore-registry-backup-button")
            .debug_selector(|| "restore-registry-backup-button".into())
            .flex_none()
            .h(px(34.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .text_size(px(12.))
            .text_color(rgb(if actions_enabled { TEXT } else { MUTED }))
            .when(actions_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.choose_registry_restore_file(cx)))
            .action_focus(
                &restore_focus,
                gpui::Role::Button,
                t("backup.restore_label"),
            )
            .when(!actions_enabled, |element| {
                element.aria_description(disabled_reason.unwrap_or(""))
            })
            .child(t("backup.restore"));

        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted_label(t("backup.heading")))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .child(t("backup.note")),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(backup_button)
                    .child(restore_button),
            );

        if let Some(path) = &self.pending_registry_restore {
            let confirm_focus = self.action_focus("action:confirm-registry-restore", cx);
            let cancel_focus = self.action_focus("action:cancel-registry-restore", cx);
            let confirm_button = div()
                .id("confirm-registry-restore")
                .debug_selector(|| "confirm-registry-restore".into())
                .flex_none()
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(rgb(0x8b2c2c))
                .text_size(px(12.))
                .text_color(rgb(0xffffff))
                .cursor(CursorStyle::PointingHand)
                .on_click(
                    cx.listener(|this, _, window, cx| this.confirm_registry_restore(window, cx)),
                )
                .action_focus(
                    &confirm_focus,
                    gpui::Role::Button,
                    t("backup.confirm_restore"),
                )
                .child(t("backup.restore_button"));
            let cancel_button = div()
                .id("cancel-registry-restore")
                .debug_selector(|| "cancel-registry-restore".into())
                .flex_none()
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(PANEL_ALT))
                .text_size(px(12.))
                .text_color(rgb(TEXT))
                .cursor(CursorStyle::PointingHand)
                .on_click(
                    cx.listener(|this, _, window, cx| this.cancel_registry_restore(window, cx)),
                )
                .action_focus(
                    &cancel_focus,
                    gpui::Role::Button,
                    t("backup.cancel_restore"),
                )
                .child(t("common.cancel"));
            section = section.child(
                div()
                    .id("registry-restore-confirmation")
                    .debug_selector(|| "registry-restore-confirmation".into())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(0x7a5a2f))
                    .bg(rgb(0x2a2214))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(AMBER))
                            .whitespace_normal()
                            .child(format!("Restore the registry from {}?", path.display())),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(0xc9d1d9))
                            .child(t("backup.restore_warning")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(confirm_button)
                            .child(cancel_button),
                    ),
            );
        }

        section.into_any_element()
    }

    fn feature_tag(&self, label: &'static str) -> AnyElement {
        div()
            .px_3()
            .py_1()
            .rounded(px(999.))
            .bg(rgb(PANEL_ALT))
            .border_1()
            .border_color(rgb(BORDER))
            .text_size(px(11.))
            .text_color(rgb(ACCENT))
            .child(label)
            .into_any_element()
    }

    fn render_sidebar(
        &self,
        view: &RepositoryView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let branch = &view.branch;
        let branch_name = if branch.detached {
            t("sidebar.detached_head").to_owned()
        } else if branch.unborn {
            tf(
                "sidebar.no_commits",
                &[("label", branch.head.as_deref().unwrap_or("unborn"))],
            )
        } else {
            branch
                .head
                .clone()
                .unwrap_or_else(|| t("sidebar.unknown_branch").into())
        };

        let mut meta_lines: Vec<String> = Vec::new();
        if let Some(oid) = &branch.oid {
            meta_lines.push(format!("HEAD {}", short_oid(oid)));
        }
        if let Some(upstream) = &branch.upstream {
            meta_lines.push(format!("Tracking {upstream}"));
        }
        if let Some(counts) = &branch.ahead_behind {
            let ahead = counts.ahead.to_string();
            let behind = counts.behind.to_string();
            meta_lines.push(tf(
                "sidebar.ahead_behind",
                &[("ahead", ahead.as_str()), ("behind", behind.as_str())],
            ));
        }
        let staged = view
            .files
            .iter()
            .filter(|file| file.staged && !file.conflicted)
            .count();
        let unstaged = view
            .files
            .iter()
            .filter(|file| file.unstaged && !file.conflicted)
            .count();
        let conflicts = view.files.iter().filter(|file| file.conflicted).count();

        let mut summary = panel_style()
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted_label(t("sidebar.current_branch")))
            .child(
                div()
                    .text_size(px(19.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .whitespace_normal()
                    .child(branch_name),
            );
        for line in meta_lines {
            summary = summary.child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(line));
        }
        summary = summary
            .child(
                div()
                    .mt_1()
                    .text_size(px(12.))
                    .text_color(rgb(0x79c0ff))
                    .whitespace_normal()
                    .child(view.root_path.clone()),
            )
            .child(
                div()
                    .mt_2()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.count_chip("staged", staged, GREEN))
                    .child(self.count_chip("unstaged", unstaged, ACCENT))
                    .child(self.count_chip("conflict", conflicts, AMBER)),
            );

        let branch_editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.branch_name_value.clone(),
                true,
                t("sidebar.new_branch_placeholder"),
                window,
                cx,
            )
        });
        let branch_focus = branch_editor.read(cx).focus_handle.clone();
        let branch_focused = branch_focus.is_focused(window);
        let create_enabled = !self.working && !view.branch.unborn && view.operation.is_none();
        let create_focus = self.action_focus("action:create-branch", cx);
        let create_disabled_reason = if self.working {
            t("topbar.disabled_operation")
        } else if view.branch.unborn {
            "Disabled: create the first commit before adding a branch."
        } else {
            "Disabled: finish or abort the current operation before adding a branch."
        };
        let branch_input = div()
            .id("branch-name-input")
            .debug_selector(|| "branch-name-input".into())
            .key_context("TextInput")
            .track_focus(&branch_focus)
            .role(gpui::Role::TextInput)
            .aria_label(t("sidebar.new_branch_placeholder"))
            .map(standard_actions(branch_editor.clone()))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.request_create_branch(cx)))
            .flex_1()
            .min_w(px(0.))
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if branch_focused { ACCENT } else { BORDER }))
            .bg(rgb(INPUT_BG))
            .cursor(CursorStyle::IBeam)
            .line_height(px(18.))
            .text_size(px(12.))
            .text_color(rgb(TEXT))
            .child(branch_editor.cached(StyleRefinement::default().size_full()));
        let create_branch_button = div()
            .id("create-branch-button")
            .debug_selector(|| "create-branch-button".into())
            .flex_none()
            .h(px(30.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(rgb(if create_enabled {
                ACCENT_DARK
            } else {
                0x1b2a3f
            }))
            .text_size(px(11.))
            .text_color(rgb(if create_enabled { 0xffffff } else { MUTED }))
            .when(create_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.request_create_branch(cx)))
            .action_focus(
                &create_focus,
                gpui::Role::Button,
                t("sidebar.create_branch"),
            )
            .when(!create_enabled, |element| {
                element.aria_description(create_disabled_reason)
            })
            .child(t("common.create"));
        let create_branch_row = div()
            .flex_none()
            .px_3()
            .py_3()
            .border_b_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(branch_input)
                    .child(create_branch_button),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(if view.operation.is_some() {
                        "Finish or abort the current operation before adding a branch."
                    } else if view.branch.unborn {
                        "Create the first commit before adding a branch."
                    } else {
                        t("sidebar.create_branch_hint")
                    }),
            );

        let mut branch_rows: Vec<AnyElement> = Vec::new();
        for (index, branch) in self.branches.iter().enumerate() {
            let active = match &self.selected_branch {
                Some(selected) => selected == &branch.full_name,
                None => branch.is_head,
            };
            let is_remote = branch.kind == ghd_contracts::BranchKindView::Remote;
            let full_name = branch.full_name.clone();
            let upstream = branch
                .upstream
                .clone()
                .unwrap_or_else(|| branch.full_name.clone());
            let branch_description = format!(
                "{}Upstream {upstream}",
                if branch.is_head {
                    "Current branch. "
                } else if is_remote {
                    "Remote branch. "
                } else {
                    ""
                }
            );
            let row_focus = self.action_focus(&format!("branch:{}", branch.full_name), cx);
            let mut row = div()
                .id(("branch-row", index))
                .debug_selector(|| format!("branch-row-{index}"))
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(7.))
                .cursor(CursorStyle::PointingHand)
                .when(active, |element| {
                    element
                        .bg(rgb(0x1b2d45))
                        .border_1()
                        .border_color(rgb(0x2f5a88))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_branch(full_name.clone(), cx);
                }))
                .action_focus(
                    &row_focus,
                    gpui::Role::ListItem,
                    tf("sidebar.branch_label", &[("name", branch.name.as_str())]),
                )
                .aria_selected(active)
                .aria_description(branch_description)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(rgb(if active { TEXT } else { 0xc9d1d9 }))
                                .child(branch.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(MUTED))
                                .whitespace_nowrap()
                                .child(upstream),
                        ),
                );
            if branch.is_head {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(rgb(GREEN))
                        .child("HEAD"),
                );
            } else if is_remote {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(rgb(0xbc8cff))
                        .child(t("sidebar.remote")),
                );
            }
            let selected_for_actions =
                self.selected_branch.as_deref() == Some(branch.full_name.as_str());
            if selected_for_actions && !is_remote && !branch.is_head && view.operation.is_none() {
                let actions_enabled = !self.working;
                let checkout_full_name = branch.full_name.clone();
                let merge_full_name = branch.full_name.clone();
                let delete_full_name = branch.full_name.clone();
                let checkout_focus =
                    self.action_focus(&format!("branch-checkout:{}", branch.full_name), cx);
                let merge_focus =
                    self.action_focus(&format!("branch-merge:{}", branch.full_name), cx);
                let delete_focus =
                    self.action_focus(&format!("branch-delete:{}", branch.full_name), cx);
                row = row
                    .child(
                        div()
                            .id("checkout-branch")
                            .debug_selector(|| "checkout-branch".into())
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(10.))
                            .text_color(rgb(if actions_enabled { ACCENT } else { MUTED }))
                            .when(actions_enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.request_switch_branch(checkout_full_name.clone(), cx);
                            }))
                            .action_focus(
                                &checkout_focus,
                                gpui::Role::Button,
                                format!("Checkout {}", branch.name),
                            )
                            .when(!actions_enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(t("common.checkout")),
                    )
                    .child(
                        div()
                            .id("merge-branch")
                            .debug_selector(|| "merge-branch".into())
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(10.))
                            .text_color(rgb(if actions_enabled { ACCENT } else { MUTED }))
                            .when(actions_enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.request_merge_branch(merge_full_name.clone(), cx);
                            }))
                            .action_focus(
                                &merge_focus,
                                gpui::Role::Button,
                                format!("Merge {}", branch.name),
                            )
                            .when(!actions_enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child("Merge"),
                    )
                    .child(
                        div()
                            .id("delete-branch")
                            .debug_selector(|| "delete-branch".into())
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(0x5b2a2f))
                            .bg(rgb(0x21151a))
                            .text_size(px(10.))
                            .text_color(rgb(if actions_enabled { RED } else { MUTED }))
                            .when(actions_enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.request_delete_branch_confirmation(
                                    delete_full_name.clone(),
                                    cx,
                                );
                            }))
                            .action_focus(
                                &delete_focus,
                                gpui::Role::Button,
                                format!("Delete {}", branch.name),
                            )
                            .when(!actions_enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(t("common.delete")),
                    );
            }
            branch_rows.push(row.into_any_element());
        }

        let branch_body: AnyElement = if branch_rows.is_empty() {
            div()
                .px_3()
                .py_3()
                .text_color(rgb(MUTED))
                .child(if self.branches_loading {
                    t("sidebar.branches_loading")
                } else {
                    t("sidebar.no_branches")
                })
                .into_any_element()
        } else {
            div()
                .id("branches-scroll")
                .debug_selector(|| "branches-scroll".into())
                .role(gpui::Role::List)
                .aria_label(t("sidebar.branches_label"))
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .children(branch_rows)
                .into_any_element()
        };

        let mut branches_panel = panel_style()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(muted_label(t("sidebar.branches")))
                    .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(
                        if self.branches_loading {
                            "loading...".to_owned()
                        } else {
                            let count = self.branches.len().to_string();
                            tf("sidebar.branch_count", &[("count", count.as_str())])
                        },
                    )),
            )
            .child(create_branch_row);
        if let Some(full_name) = self.pending_delete_branch.clone() {
            branches_panel =
                branches_panel.child(self.render_branch_delete_confirmation(&full_name, cx));
        }
        if self.pending_delete_branch.is_none()
            && self.pending_operation_start.is_none()
            && view.operation.is_none()
            && let Some(target) = self.selected_branch.as_deref().and_then(|full_name| {
                self.branches
                    .iter()
                    .find(|branch| branch.full_name == full_name)
            })
            && target.kind == ghd_contracts::BranchKindView::Local
            && !target.is_head
        {
            branches_panel =
                branches_panel.child(self.render_rebase_branch_action(view, target, cx));
        }
        let branches_panel = branches_panel.child(branch_body);

        div()
            .w(px(276.))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(summary)
            .child(branches_panel)
            .into_any_element()
    }

    fn render_rebase_branch_action(
        &self,
        view: &RepositoryView,
        target: &BranchRefView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = !self.working && !view.branch.unborn && !view.branch.detached;
        let hint = if view.branch.unborn {
            "Create a first commit before rebasing.".to_owned()
        } else if view.branch.detached {
            "Check out a branch before rebasing onto another branch.".to_owned()
        } else {
            format!(
                "Rebase {} onto {}. Rewrites history; conflicts can be resumed from the operation banner.",
                view.branch.head.as_deref().unwrap_or("HEAD"),
                target.name
            )
        };
        let full_name = target.full_name.clone();
        let todo_full_name = target.full_name.clone();
        let selected_mode = self.rebase_empty_mode;
        let disabled_description = if self.working {
            t("topbar.disabled_operation")
        } else if view.branch.unborn {
            "Disabled: create a first commit before rebasing."
        } else {
            "Disabled: check out a branch before rebasing onto another branch."
        };
        let mut mode_buttons: Vec<AnyElement> = Vec::new();
        for mode in [
            RebaseEmptyMode::Drop,
            RebaseEmptyMode::Keep,
            RebaseEmptyMode::Stop,
        ] {
            let selected = mode == selected_mode;
            let slug = match mode {
                RebaseEmptyMode::Drop => "drop",
                RebaseEmptyMode::Keep => "keep",
                RebaseEmptyMode::Stop => "stop",
            };
            let id = format!("rebase-empty-mode-{slug}");
            let debug = id.clone();
            let focus = self.action_focus(&format!("rebase-mode:{slug}"), cx);
            mode_buttons.push(
                div()
                    .id(id)
                    .debug_selector(move || debug.clone())
                    .flex_1()
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(if selected { ACCENT_DARK } else { BORDER }))
                    .bg(rgb(if selected { 0x1c375f } else { PANEL }))
                    .text_size(px(10.))
                    .text_color(rgb(if selected { 0xffffff } else { MUTED }))
                    .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_rebase_empty_mode(mode, cx)),
                    )
                    .action_focus(
                        &focus,
                        gpui::Role::RadioButton,
                        format!("Empty commit mode: {}", rebase_empty_mode_name(mode)),
                    )
                    .aria_toggled(if selected {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .when(!enabled, |element| {
                        element.aria_description(disabled_description)
                    })
                    .child(rebase_empty_mode_name(mode))
                    .into_any_element(),
            );
        }
        let rebase_focus = self.action_focus("action:rebase-branch", cx);
        let todo_focus = self.action_focus("action:rebase-todo-open", cx);
        div()
            .id("rebase-branch-action")
            .debug_selector(|| "rebase-branch-action".into())
            .flex_none()
            .mx_3()
            .mt_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(hint),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child("When a replayed commit becomes empty:"),
                    )
                    .child(div().flex().gap_1().children(mode_buttons))
                    .child(
                        div()
                            .id("rebase-empty-mode-description")
                            .debug_selector(|| "rebase-empty-mode-description".into())
                            .text_size(px(10.))
                            .text_color(rgb(0xc9d1d9))
                            .whitespace_normal()
                            .child(rebase_empty_mode_description(selected_mode)),
                    )
                    .child(
                        div()
                            .text_size(px(9.))
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child("Clean cherry-picks are reapplied so this choice also covers commits already upstream (--reapply-cherry-picks)."),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("rebase-branch-button")
                            .debug_selector(|| "rebase-branch-button".into())
                            .flex_1()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_rebase_branch_confirmation(full_name.clone(), cx)
                            }))
                            .action_focus(
                                &rebase_focus,
                                gpui::Role::Button,
                                format!("Rebase onto {}", target.name),
                            )
                            .when(!enabled, |element| {
                                element.aria_description(disabled_description)
                            })
                            .child("Rebase onto"),
                    )
                    .child(
                        div()
                            .id("rebase-todo-open")
                            .debug_selector(|| "rebase-todo-open".into())
                            .flex_1()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { ACCENT } else { MUTED }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_open_rebase_todo(todo_full_name.clone(), cx)
                            }))
                            .action_focus(
                                &todo_focus,
                                gpui::Role::Button,
                                format!("Edit todo for {}", target.name),
                            )
                            .when(!enabled, |element| {
                                element.aria_description(disabled_description)
                            })
                            .child("Edit todo..."),
                    ),
            )
            .into_any_element()
    }

    fn render_branch_delete_confirmation(
        &self,
        full_name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let display_name = full_name.strip_prefix("refs/heads/").unwrap_or(full_name);
        let enabled = !self.working;
        let cancel_focus = self.action_focus("action:cancel-delete-branch", cx);
        let confirm_focus = self.action_focus("action:confirm-delete-branch", cx);
        div()
            .id("branch-delete-confirmation")
            .debug_selector(|| "branch-delete-confirmation".into())
            .flex_none()
            .mx_3()
            .mt_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(0x7a3036))
            .bg(rgb(0x2a1518))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(format!("Delete local branch {display_name}?")),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child("Safe delete removes it only when it is fully merged; Git refuses unmerged or checked-out branches. This cannot be undone."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cancel-delete-branch")
                            .debug_selector(|| "cancel-delete-branch".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_delete_branch(cx)))
                            .action_focus(
                                &cancel_focus,
                                gpui::Role::Button,
                                "Cancel branch deletion",
                            )
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id("confirm-delete-branch")
                            .debug_selector(|| "confirm-delete-branch".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(0x8b2c2c))
                            .text_size(px(11.))
                            .text_color(rgb(0xffffff))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_branch(cx)))
                            .action_focus(
                                &confirm_focus,
                                gpui::Role::Button,
                                format!("Delete branch {display_name}"),
                            )
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child("Delete branch"),
                    ),
            )
            .into_any_element()
    }

    fn count_chip(&self, label: &'static str, count: usize, color: u32) -> AnyElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(999.))
            .bg(rgb(PANEL_ALT))
            .border_1()
            .border_color(rgb(BORDER))
            .text_size(px(10.))
            .text_color(rgb(if count > 0 { color } else { MUTED }))
            .child(format!("{count} {label}"))
            .into_any_element()
    }

    fn render_center(&self, view: &RepositoryView, cx: &mut Context<Self>) -> AnyElement {
        let mut file_rows: Vec<AnyElement> = Vec::new();
        for (index, file) in view.files.iter().enumerate() {
            file_rows.push(self.render_file_row(index, file, cx));
        }

        let changes_body: AnyElement = if file_rows.is_empty() {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_color(rgb(GREEN))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t("changes.clean")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(t("changes.clean_detail")),
                )
                .into_any_element()
        } else {
            div()
                .id("changes-scroll")
                .role(gpui::Role::List)
                .aria_label(t("changes.list_label"))
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .children(file_rows)
                .into_any_element()
        };

        let mut changes_panel = panel_style()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(muted_label(t("changes.heading")))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(MUTED))
                                    .child(t("changes.staging_mode")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "{} {}",
                                view.files.len(),
                                if view.files.len() == 1 {
                                    "file"
                                } else {
                                    "files"
                                }
                            )),
                    ),
            );
        if let Some(path) = self.pending_discard.clone() {
            changes_panel = changes_panel.child(self.render_discard_confirmation(&path, view, cx));
        }
        let changes_panel = changes_panel.child(changes_body);

        let selected_commit_oid = self.selected_commit.clone();
        let selected_commit_range = self.selected_commit_range.as_ref();
        let mut commit_rows: Vec<AnyElement> = Vec::new();
        for (index, commit) in self.history.iter().enumerate() {
            let short = short_oid(&commit.oid);
            let is_selected = selected_commit_oid.as_deref() == Some(commit.oid.as_str());
            let in_cherry_pick_range = selected_commit_range
                .is_some_and(|range| range.iter().any(|oid| oid == &commit.oid));
            let clicked_oid = commit.oid.clone();
            let subject = if commit.subject.is_empty() {
                t("history.no_subject").to_owned()
            } else {
                commit.subject.clone()
            };
            let row_focus = self.action_focus(&format!("commit:{}", commit.oid), cx);
            let row_label = tf(
                "history.commit_label",
                &[("short", short.as_str()), ("subject", subject.as_str())],
            );
            let mut row_description =
                format!("{short} · {} · {}", commit.author_name, commit.authored_at);
            if in_cherry_pick_range {
                row_description.push_str(". Included in the selected Cherry-pick range.");
            }
            commit_rows.push(
                div()
                    .id(("commit-row", index))
                    .debug_selector(|| format!("commit-row-{index}"))
                    .w_full()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded(px(6.))
                    .cursor(CursorStyle::PointingHand)
                    .when(is_selected || in_cherry_pick_range, |element| {
                        element.bg(rgb(0x1c2c43))
                    })
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if event.modifiers().shift {
                            this.extend_commit_selection(clicked_oid.clone(), cx);
                        } else {
                            this.select_commit(clicked_oid.clone(), cx);
                        }
                    }))
                    .action_focus(&row_focus, gpui::Role::ListItem, row_label)
                    .aria_selected(is_selected || in_cherry_pick_range)
                    .aria_description(row_description.clone())
                    .child(
                        div()
                            .text_color(rgb(0xdbe6f1))
                            .whitespace_normal()
                            .child(subject),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .whitespace_nowrap()
                            .child(row_description),
                    )
                    .into_any_element(),
            );
        }
        let history_body: AnyElement = if commit_rows.is_empty() {
            div()
                .p_4()
                .text_color(rgb(MUTED))
                .child(if self.history_loading {
                    t("history.loading")
                } else {
                    t("history.empty")
                })
                .into_any_element()
        } else {
            div()
                .id("history-scroll")
                .debug_selector(|| "history-scroll".into())
                .role(gpui::Role::List)
                .aria_label(t("history.list_label"))
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .children(commit_rows)
                .into_any_element()
        };

        let selected_commit = self
            .selected_commit
            .as_deref()
            .and_then(|oid| self.history.iter().find(|commit| commit.oid == oid));
        let selected_commit_actions =
            selected_commit.map(|commit| self.render_selected_commit_actions(view, commit, cx));

        let history_label = match &self.selected_branch {
            Some(branch) => branch.clone(),
            None => "HEAD".to_owned(),
        };
        let history_panel = panel_style()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(muted_label(t("history.heading")))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(MUTED))
                                    .child(history_label),
                            ),
                    )
                    .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(
                        if self.history_loading {
                            "loading...".to_owned()
                        } else {
                            let count = self.history.len().to_string();
                            tf("history.count", &[("count", count.as_str())])
                        },
                    )),
            )
            .when_some(selected_commit_actions, |element, actions| {
                element.child(actions)
            })
            .child(history_body);

        div()
            .w(px(390.))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(changes_panel)
            .child(history_panel)
            .into_any_element()
    }

    fn render_selected_commit_actions(
        &self,
        view: &RepositoryView,
        commit: &CommitSummaryView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let short = short_oid(&commit.oid);
        let is_merge = commit.parent_oids.len() > 1;
        let active_range = self
            .selected_commit_range
            .as_ref()
            .filter(|range| range.len() >= 2);
        let range_count = active_range.map(Vec::len);
        let has_branch = !view.branch.unborn && !view.branch.detached;
        let enabled = !self.working && view.operation.is_none() && has_branch && !is_merge;
        let hint = if is_merge {
            "Merge commits need a mainline parent; cherry-pick/revert is not supported for this commit."
                .to_owned()
        } else if view.operation.is_some() {
            "Finish or abort the current operation before starting another one.".to_owned()
        } else if view.branch.unborn {
            "Create a first commit before cherry-picking or reverting.".to_owned()
        } else if view.branch.detached {
            "Check out a branch before cherry-picking or reverting.".to_owned()
        } else if let Some(count) = range_count {
            format!(
                "{count} commits selected for Cherry-pick, oldest to newest. Git applies them in order onto {}. Shift-click another commit to move the endpoint, or click a row normally to clear the range. Revert requires a single selection.",
                view.branch.head.as_deref().unwrap_or("HEAD")
            )
        } else {
            format!(
                "Selected {short}. Actions target current branch {}. Shift-click another commit to select a contiguous non-merge first-parent range for Cherry-pick. Select this row again to clear.",
                view.branch.head.as_deref().unwrap_or("HEAD")
            )
        };
        let cherry_pick_label = range_count
            .map(|count| format!("Cherry-pick range ({count})"))
            .unwrap_or_else(|| "Cherry-pick".to_owned());
        let cherry_oid = commit.oid.clone();
        let revert_oid = commit.oid.clone();
        let mut panel = div()
            .id("commit-actions")
            .debug_selector(|| "commit-actions".into())
            .flex_none()
            .mx_3()
            .mt_3()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(if enabled { 0xc9d1d9 } else { MUTED }))
                    .whitespace_normal()
                    .child(hint.clone()),
            );
        if let Some(range) = active_range {
            let oldest = short_oid(&range[0]);
            let newest = short_oid(&range[range.len() - 1]);
            panel = panel.child(
                div()
                    .id("cherry-pick-range-info")
                    .debug_selector(|| "cherry-pick-range-info".into())
                    .text_size(px(11.))
                    .text_color(rgb(ACCENT))
                    .whitespace_normal()
                    .child(format!(
                        "CHERRY-PICK RANGE: {} commits, oldest first: {oldest} → {newest}.",
                        range.len()
                    )),
            );
        }
        let cherry_focus = self.action_focus("action:cherry-pick-commit", cx);
        let revert_focus = self.action_focus("action:revert-commit", cx);
        let allow_empty_focus = self.action_focus("action:cherry-pick-allow-empty", cx);
        let disabled_description = if self.working {
            t("topbar.disabled_operation").to_owned()
        } else {
            format!("Disabled: {hint}")
        };
        let mut buttons = div().flex().items_center().gap_2().child(
            div()
                .id("cherry-pick-commit-button")
                .debug_selector(|| "cherry-pick-commit-button".into())
                .flex_none()
                .px_3()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                .text_size(px(11.))
                .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_cherry_pick_commit_confirmation(cherry_oid.clone(), cx)
                }))
                .action_focus(&cherry_focus, gpui::Role::Button, cherry_pick_label.clone())
                .when(!enabled, |element| {
                    element.aria_description(disabled_description.clone())
                })
                .child(cherry_pick_label),
        );
        if range_count.is_none() {
            buttons = buttons.child(
                div()
                    .id("revert-commit-button")
                    .debug_selector(|| "revert-commit-button".into())
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(0x7a3036))
                    .bg(rgb(0x21151a))
                    .text_size(px(11.))
                    .text_color(rgb(if enabled { RED } else { MUTED }))
                    .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_revert_commit_confirmation(revert_oid.clone(), cx)
                    }))
                    .action_focus(&revert_focus, gpui::Role::Button, "Revert")
                    .when(!enabled, |element| {
                        element.aria_description(disabled_description.clone())
                    })
                    .child("Revert"),
            );
        }
        panel = panel
            .child(buttons)
            .child(
                div()
                    .id("cherry-pick-allow-empty-toggle")
                    .debug_selector(|| "cherry-pick-allow-empty-toggle".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_cherry_pick_allow_empty(cx)
                    }))
                    .action_focus(
                        &allow_empty_focus,
                        gpui::Role::CheckBox,
                        "Allow empty cherry-pick commits (--allow-empty)",
                    )
                    .aria_toggled(if self.cherry_pick_allow_empty {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .when(!enabled, |element| {
                        element.aria_description(disabled_description.clone())
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(15.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(if self.cherry_pick_allow_empty {
                                ACCENT
                            } else {
                                BORDER
                            }))
                            .bg(rgb(if self.cherry_pick_allow_empty {
                                ACCENT_DARK
                            } else {
                                INPUT_BG
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(rgb(0xffffff))
                            .child(if self.cherry_pick_allow_empty { "✓" } else { "" }),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { TEXT } else { MUTED }))
                            .whitespace_normal()
                            .child(
                                "Cherry-pick only: preserve initially empty commits (--allow-empty)",
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("Git's --allow-empty keeps commits that were already empty. A commit that becomes empty after conflict resolution still needs Skip or Git CLI."),
            );
        panel.into_any_element()
    }

    fn render_file_row(
        &self,
        index: usize,
        file: &FileChangeView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_file.as_deref() == Some(file.path.as_str());
        let kind = change_kind_label(&file.kind);
        let mut tags = vec![kind];
        if file.conflicted {
            tags.push("conflict");
        } else {
            if file.staged {
                tags.push("staged");
            }
            if file.unstaged {
                tags.push("unstaged");
            }
        }
        let detail = tags.join(" · ");
        let dot_color = change_kind_color(&file.kind);
        let path_label = file.path.clone();
        let selected_for_click = file.path.clone();
        let select_focus = self.action_focus(&format!("file:{}", file.path), cx);

        let mut row = div()
            .id(("file-row", index))
            .debug_selector(|| format!("file-row-{index}"))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .rounded(px(7.))
            .when(selected, |element| element.bg(rgb(0x1c2c43)))
            .child(
                div()
                    .id(("file-select", index))
                    .debug_selector(|| format!("file-select-{index}"))
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_file(selected_for_click.clone(), cx);
                    }))
                    .action_focus(
                        &select_focus,
                        gpui::Role::ListItem,
                        tf("changes.file_label", &[("path", file.path.as_str())]),
                    )
                    .aria_selected(selected)
                    .aria_description(detail.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(7.))
                                    .rounded(px(999.))
                                    .bg(rgb(dot_color)),
                            )
                            .child(
                                div().flex_1().min_w(px(0.)).overflow_hidden().child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(rgb(if selected { 0xffffff } else { TEXT }))
                                        .child(path_label),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(if file.conflicted { AMBER } else { MUTED }))
                            .child(detail),
                    ),
            );

        let action_color = if self.working { MUTED } else { ACCENT };
        if !file.conflicted {
            if file.unstaged {
                let path = file.path.clone();
                let stage_focus = self.action_focus(&format!("stage:{}", file.path), cx);
                row = row.child(
                    div()
                        .id(("stage-button", index))
                        .debug_selector(|| format!("stage-button-{index}"))
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(PANEL_ALT))
                        .text_size(px(11.))
                        .text_color(rgb(action_color))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_stage(path.clone(), cx);
                        }))
                        .action_focus(
                            &stage_focus,
                            gpui::Role::Button,
                            tf("changes.stage_label", &[("path", file.path.as_str())]),
                        )
                        .when(self.working, |element| {
                            element.aria_description(t("topbar.disabled_operation"))
                        })
                        .child(t("common.stage")),
                );
            }
            if file.staged {
                let path = file.path.clone();
                let unstage_focus = self.action_focus(&format!("unstage:{}", file.path), cx);
                row = row.child(
                    div()
                        .id(("unstage-button", index))
                        .debug_selector(|| format!("unstage-button-{index}"))
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(PANEL_ALT))
                        .text_size(px(11.))
                        .text_color(rgb(action_color))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_unstage(path.clone(), cx);
                        }))
                        .action_focus(
                            &unstage_focus,
                            gpui::Role::Button,
                            tf("changes.unstage_label", &[("path", file.path.as_str())]),
                        )
                        .when(self.working, |element| {
                            element.aria_description(t("topbar.disabled_operation"))
                        })
                        .child(t("common.unstage")),
                );
            }
            if file.unstaged && file.original_path.is_none() {
                let path = file.path.clone();
                let discard_focus = self.action_focus(&format!("discard:{}", file.path), cx);
                row = row.child(
                    div()
                        .id(("discard-button", index))
                        .debug_selector(|| format!("discard-button-{index}"))
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(0x5b2a2f))
                        .bg(rgb(0x21151a))
                        .text_size(px(11.))
                        .text_color(rgb(if self.working { MUTED } else { RED }))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_discard_confirmation(path.clone(), cx);
                        }))
                        .action_focus(
                            &discard_focus,
                            gpui::Role::Button,
                            tf("changes.discard_label", &[("path", file.path.as_str())]),
                        )
                        .when(self.working, |element| {
                            element.aria_description(t("topbar.disabled_operation"))
                        })
                        .child(t("common.discard")),
                );
            }
        } else {
            let path = file.path.clone();
            let resolve_focus = self.action_focus(&format!("resolve:{}", file.path), cx);
            row = row.child(
                div()
                    .id(("resolve-button", index))
                    .debug_selector(|| format!("resolve-button-{index}"))
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(0x7a5a2f))
                    .bg(rgb(0x2a2214))
                    .text_size(px(11.))
                    .text_color(rgb(if self.working { MUTED } else { AMBER }))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_mark_conflict_resolved(path.clone(), cx);
                    }))
                    .action_focus(
                        &resolve_focus,
                        gpui::Role::Button,
                        tf(
                            "changes.mark_resolved_label",
                            &[("path", file.path.as_str())],
                        ),
                    )
                    .when(self.working, |element| {
                        element.aria_description(t("topbar.disabled_operation"))
                    })
                    .child(t("common.mark_resolved")),
            );
        }
        row.into_any_element()
    }

    fn render_discard_confirmation(
        &self,
        path: &str,
        view: &RepositoryView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let untracked = view
            .files
            .iter()
            .find(|file| file.path == path)
            .is_some_and(|file| file.kind == FileChangeKindView::Untracked);
        let detail = if untracked {
            "This untracked file will be permanently deleted."
        } else {
            "The worktree will be restored from the staged index. Staged content is kept."
        };
        let confirm_label = if untracked {
            t("changes.delete_untracked")
        } else {
            t("changes.discard_unstaged")
        };
        let cancel_focus = self.action_focus("action:cancel-discard", cx);
        let confirm_focus = self.action_focus("action:confirm-discard", cx);

        div()
            .id("discard-confirmation")
            .debug_selector(|| "discard-confirmation".into())
            .flex_none()
            .mx_3()
            .mt_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(0x7a3036))
            .bg(rgb(0x2a1518))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(format!("Discard unstaged changes to {path}?")),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(format!("{detail} This cannot be undone.")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cancel-discard")
                            .debug_selector(|| "cancel-discard".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_discard(cx)))
                            .action_focus(&cancel_focus, gpui::Role::Button, "Cancel discard")
                            .when(self.working, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id("confirm-discard")
                            .debug_selector(|| "confirm-discard".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(0x8b2c2c))
                            .text_size(px(11.))
                            .text_color(rgb(0xffffff))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_discard(cx)))
                            .action_focus(&confirm_focus, gpui::Role::Button, confirm_label)
                            .when(self.working, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(confirm_label),
                    ),
            )
            .into_any_element()
    }

    fn render_right(
        &self,
        view: &RepositoryView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(self.render_diff_panel(view, window, cx))
            .child(self.render_commit_panel(window, cx))
            .into_any_element()
    }

    fn render_diff_panel(
        &self,
        view: &RepositoryView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_file = self
            .selected_file
            .as_deref()
            .and_then(|path| view.files.iter().find(|file| file.path == path));

        let selected_conflict = selected_file.is_some_and(|file| file.conflicted);
        let conflict_summary = self.conflict.as_ref().map(|details| {
            if self.conflict_show_combined_diff {
                "combined diff".to_owned()
            } else {
                format!("{} index stages", details.stages.len())
            }
        });
        let mut header_left = div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w(px(0.))
            .child(muted_label(if selected_conflict {
                t("diff.conflict_heading")
            } else {
                t("diff.heading")
            }));
        if let Some(file) = selected_file {
            header_left = header_left
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div().min_w(px(0.)).overflow_hidden().child(
                                div()
                                    .whitespace_nowrap()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(file.path.clone()),
                            ),
                        )
                        .when_some(self.diff.as_ref(), |element, diff| {
                            element
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(rgb(GREEN))
                                        .child(format!("+{}", diff.added_lines)),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(rgb(RED))
                                        .child(format!("-{}", diff.removed_lines)),
                                )
                        }),
                )
                .when_some(conflict_summary, |element, summary| {
                    element.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(AMBER))
                            .child(summary),
                    )
                });
        } else {
            header_left = header_left.child(
                div()
                    .text_color(rgb(MUTED))
                    .child(t("diff.select_changed_file")),
            );
        }

        let mut mode_buttons: Vec<AnyElement> = Vec::new();
        if let Some(file) = selected_file {
            if file.unstaged {
                let focus = self.action_focus("diff-mode:unstaged", cx);
                mode_buttons.push(diff_mode_button(
                    t("diff.unstaged"),
                    false,
                    self.diff_staged == Some(false),
                    !self.working,
                    &focus,
                    cx,
                ));
            }
            if file.staged {
                let focus = self.action_focus("diff-mode:staged", cx);
                mode_buttons.push(diff_mode_button(
                    t("diff.staged"),
                    true,
                    self.diff_staged == Some(true),
                    !self.working,
                    &focus,
                    cx,
                ));
            }
        }
        if selected_conflict {
            let focus = self.action_focus("conflict-mode:stages", cx);
            mode_buttons.push(conflict_mode_button(
                t("diff.stages"),
                false,
                !self.conflict_show_combined_diff,
                !self.working,
                &focus,
                cx,
            ));
            let focus = self.action_focus("conflict-mode:combined", cx);
            mode_buttons.push(conflict_mode_button(
                t("diff.combined"),
                true,
                self.conflict_show_combined_diff,
                !self.working,
                &focus,
                cx,
            ));
        }

        let mut body_children: Vec<AnyElement> = Vec::new();
        if selected_file.is_none() {
            body_children.push(
                div()
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_color(rgb(0xc9d1d9)).child(t("diff.empty_title")))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(t("diff.empty_hint")),
                    )
                    .into_any_element(),
            );
        } else if let Some(error) = &self.diff_error {
            body_children.push(render_inline_error(error));
        } else if self.diff_loading {
            body_children.push(
                div()
                    .p_5()
                    .text_color(rgb(MUTED))
                    .child(t("diff.loading"))
                    .into_any_element(),
            );
        } else if let Some(details) = &self.conflict {
            body_children.push(self.render_conflict_details(details, window, cx));
        } else if let Some(diff) = &self.diff {
            if diff.is_binary {
                body_children.push(
                    div()
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(t("diff.binary")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(t("diff.binary_detail")),
                        )
                        .into_any_element(),
                );
            } else if diff.hunks.is_empty() {
                body_children.push(
                    div()
                        .p_5()
                        .text_color(rgb(MUTED))
                        .child(t("diff.no_changes"))
                        .into_any_element(),
                );
            } else {
                let mut lines: Vec<AnyElement> = Vec::new();
                let source_staged = diff.staged;
                let hunk_action_supported = selected_file.is_some_and(|file| {
                    !file.conflicted
                        && file.kind == FileChangeKindView::Modified
                        && if source_staged {
                            file.staged
                        } else {
                            file.unstaged
                        }
                });
                let hunk_action_enabled = !self.working && hunk_action_supported;
                let hunk_count = self.selected_hunks.len();
                let line_count = self.selected_lines.len();
                let boundary_warning = line_count > 0
                    && diff.line_selection_changes_no_newline_boundary(
                        source_staged,
                        self.selected_lines.iter().copied(),
                    );
                for (hunk_index, hunk) in diff.hunks.iter().enumerate() {
                    let heading = hunk.section_heading.as_deref().unwrap_or("");
                    let hunk_selected = self.selected_hunks.contains(&hunk_index);
                    let mut header =
                        div()
                            .id(("hunk-header", hunk_index))
                            .debug_selector(move || format!("hunk-header-{hunk_index}"))
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .bg(rgb(0x172338))
                            .text_color(rgb(0x79c0ff))
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .child(div().min_w(px(0.)).flex_1().whitespace_nowrap().child(
                                format!(
                                    "@@ -{},{} +{},{} @@ {}",
                                    hunk.old_start,
                                    hunk.old_count,
                                    hunk.new_start,
                                    hunk.new_count,
                                    heading
                                ),
                            ));
                    if hunk_action_supported {
                        let select_id = format!("select-hunk-{hunk_index}");
                        let select_debug = select_id.clone();
                        let select_focus =
                            self.action_focus(&format!("select-hunk:{hunk_index}"), cx);
                        let hunk_action_focus =
                            self.action_focus(&format!("hunk-action:{hunk_index}"), cx);
                        let hunk_disabled_description = t("topbar.disabled_operation");
                        header = header.child(
                            div()
                                .id(select_id)
                                .debug_selector(move || select_debug.clone())
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(if hunk_selected { ACCENT } else { BORDER }))
                                .bg(rgb(if hunk_selected {
                                    ACCENT_DARK
                                } else {
                                    PANEL_ALT
                                }))
                                .font_family("Segoe UI")
                                .text_size(px(10.))
                                .text_color(rgb(if hunk_selected {
                                    0xffffff
                                } else if hunk_action_enabled {
                                    ACCENT
                                } else {
                                    MUTED
                                }))
                                .when(hunk_action_enabled, |element| {
                                    element.cursor(CursorStyle::PointingHand)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_hunk_selection(hunk_index, cx);
                                }))
                                .action_focus(
                                    &select_focus,
                                    gpui::Role::CheckBox,
                                    tf(
                                        "diff.select_hunk",
                                        &[("number", &(hunk_index + 1).to_string())],
                                    ),
                                )
                                .aria_toggled(if hunk_selected {
                                    gpui::Toggled::True
                                } else {
                                    gpui::Toggled::False
                                })
                                .when(!hunk_action_enabled, |element| {
                                    element.aria_description(hunk_disabled_description)
                                })
                                .child(if hunk_selected {
                                    t("diff.selected")
                                } else {
                                    t("diff.select")
                                }),
                        );
                        let action_id = format!(
                            "{}-hunk-{hunk_index}",
                            if source_staged { "unstage" } else { "stage" }
                        );
                        let action_debug = action_id.clone();
                        header = header.child(
                            div()
                                .id(action_id)
                                .debug_selector(move || action_debug.clone())
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .bg(rgb(PANEL_ALT))
                                .font_family("Segoe UI")
                                .text_size(px(10.))
                                .text_color(rgb(if hunk_action_enabled { ACCENT } else { MUTED }))
                                .when(hunk_action_enabled, |element| {
                                    element.cursor(CursorStyle::PointingHand)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if source_staged {
                                        this.request_unstage_hunk(hunk_index, cx);
                                    } else {
                                        this.request_stage_hunk(hunk_index, cx);
                                    }
                                }))
                                .action_focus(
                                    &hunk_action_focus,
                                    gpui::Role::Button,
                                    format!(
                                        "{} hunk {}",
                                        if source_staged {
                                            t("common.unstage")
                                        } else {
                                            t("common.stage")
                                        },
                                        hunk_index + 1
                                    ),
                                )
                                .when(!hunk_action_enabled, |element| {
                                    element.aria_description(hunk_disabled_description)
                                })
                                .child(if source_staged {
                                    t("diff.unstage_hunk")
                                } else {
                                    t("diff.stage_hunk")
                                }),
                        );
                    }
                    lines.push(header.into_any_element());
                    for (line_index, line) in hunk.lines.iter().enumerate() {
                        let (prefix, color, background) = match line.kind {
                            DiffLineKindView::Context => (" ", 0xc9d1d9, PANEL),
                            DiffLineKindView::Addition => ("+", 0xaff5b4, 0x102b1c),
                            DiffLineKindView::Deletion => ("-", 0xffdcd7, 0x37171c),
                            DiffLineKindView::Note => ("", MUTED, PANEL),
                        };
                        let line_selection = DiffLineSelection {
                            hunk_index,
                            line_index,
                        };
                        let line_selected = self.selected_lines.contains(&line_selection);
                        let line_active = self.line_selection_focus == Some(line_selection);
                        let mut row = div()
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py(px(1.))
                            .bg(rgb(background))
                            .text_color(rgb(color))
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .whitespace_nowrap();
                        if hunk_action_supported {
                            if matches!(
                                line.kind,
                                DiffLineKindView::Addition | DiffLineKindView::Deletion
                            ) {
                                let select_id = format!("select-line-{hunk_index}-{line_index}");
                                let select_debug = select_id.clone();
                                row = row.child(
                                    div()
                                        .id(select_id)
                                        .debug_selector(move || select_debug.clone())
                                        .role(gpui::Role::CheckBox)
                                        .aria_label(format!(
                                            "{} line: {}",
                                            if line.kind == DiffLineKindView::Deletion {
                                                t("diff.removed")
                                            } else {
                                                t("diff.added")
                                            },
                                            line.content
                                        ))
                                        .aria_toggled(if line_selected {
                                            gpui::Toggled::True
                                        } else {
                                            gpui::Toggled::False
                                        })
                                        .when(line_active, |element| {
                                            element.aria_active_descendant()
                                        })
                                        .flex_none()
                                        .size(px(14.))
                                        .rounded(px(3.))
                                        .border_1()
                                        .border_color(rgb(if line_selected {
                                            ACCENT
                                        } else {
                                            BORDER
                                        }))
                                        .bg(rgb(if line_selected { ACCENT_DARK } else { INPUT_BG }))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.))
                                        .text_color(rgb(0xffffff))
                                        .when(hunk_action_enabled, |element| {
                                            element.cursor(CursorStyle::PointingHand)
                                        })
                                        .on_click(cx.listener(
                                            move |this, event: &gpui::ClickEvent, _, cx| {
                                                if event.modifiers().shift {
                                                    this.extend_line_selection(
                                                        hunk_index, line_index, cx,
                                                    );
                                                } else {
                                                    this.toggle_line_selection(
                                                        hunk_index, line_index, cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .child(if line_selected { "✓" } else { "" }),
                                );
                            } else {
                                row = row.child(div().flex_none().size(px(14.)));
                            }
                        }
                        row = row.child(format!("{prefix}{}", line.content));
                        lines.push(row.into_any_element());
                    }
                }
                if hunk_action_supported && (line_count > 0 || hunk_count > 0) {
                    let line_mode = line_count > 0;
                    let count = if line_mode { line_count } else { hunk_count };
                    let batch_id = if line_mode {
                        if source_staged {
                            "unstage-selected-lines-button"
                        } else {
                            "stage-selected-lines-button"
                        }
                    } else if source_staged {
                        "unstage-selected-hunks-button"
                    } else {
                        "stage-selected-hunks-button"
                    };
                    let batch_debug = batch_id.to_owned();
                    let count_text = count.to_string();
                    let batch_label = if line_mode {
                        if source_staged {
                            tf(
                                "diff.unstage_selected_lines",
                                &[("count", count_text.as_str())],
                            )
                        } else {
                            tf(
                                "diff.stage_selected_lines",
                                &[("count", count_text.as_str())],
                            )
                        }
                    } else if source_staged {
                        tf(
                            "diff.unstage_selected_hunks",
                            &[("count", count_text.as_str())],
                        )
                    } else {
                        tf(
                            "diff.stage_selected_hunks",
                            &[("count", count_text.as_str())],
                        )
                    };
                    let clear_id = if line_mode {
                        "clear-line-selection-button"
                    } else {
                        "clear-hunk-selection-button"
                    };
                    let clear_debug = clear_id.to_owned();
                    let summary = if line_mode {
                        tf("diff.lines_selected", &[("count", count_text.as_str())])
                    } else {
                        tf("diff.hunks_selected", &[("count", count_text.as_str())])
                    };
                    let enabled = !self.working && !boundary_warning;
                    let clear_focus = self.action_focus(&format!("action:{clear_id}"), cx);
                    let batch_focus = self.action_focus(&format!("action:{batch_id}"), cx);
                    let batch_disabled_description = if boundary_warning {
                        "Disabled: the selected lines cross a no-final-newline boundary. Include the paired change or select the whole hunk."
                    } else {
                        t("topbar.disabled_operation")
                    };
                    body_children.push(
                        div()
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(0x13233a))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(ACCENT))
                                            .child(summary),
                                    )
                                    .when(line_mode, |element| {
                                        element.child(
                                            div()
                                                .text_size(px(9.))
                                                .text_color(rgb(MUTED))
                                                .child("Shift-click another changed line, or focus the diff and use Shift+Up/Down, to select the inclusive range from the anchor in either direction. Up/Down moves one line; Ctrl/Cmd+A selects all changed lines."),
                                        )
                                    })
                                    .when(boundary_warning, |element| {
                                        element.child(
                                            div()
                                                .id("diff-no-newline-boundary-warning")
                                                .debug_selector(|| "diff-no-newline-boundary-warning".into())
                                                .text_size(px(10.))
                                                .text_color(rgb(AMBER))
                                                .child("No-final-newline boundary: include the paired change on that boundary or select the whole hunk. This range cannot be applied alone."),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id(clear_id)
                                            .debug_selector(move || clear_debug.clone())
                                            .flex_none()
                                            .px_2()
                                            .py_1()
                                            .rounded(px(5.))
                                            .border_1()
                                            .border_color(rgb(BORDER))
                                            .bg(rgb(PANEL_ALT))
                                            .text_size(px(10.))
                                            .text_color(rgb(if enabled { TEXT } else { MUTED }))
                                            .when(enabled, |element| {
                                                element.cursor(CursorStyle::PointingHand)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.clear_diff_selection(cx);
                                                // Clicking a control used to leave the diff
                                                // focused (the button was not a tab stop);
                                                // keep arrow/Shift selection working right
                                                // after Clear selection from mouse or keyboard.
                                                this.diff_keyboard_focus.focus(window, cx);
                                            }))
                                            .action_focus(
                                                &clear_focus,
                                                gpui::Role::Button,
                                                t("diff.clear_selection"),
                                            )
                                            .when(self.working, |element| {
                                                element.aria_description(
                                                    t("topbar.disabled_operation"),
                                                )
                                            })
                                            .child(t("diff.clear_selection")),
                                    )
                                    .child(
                                        div()
                                            .id(batch_id)
                                            .debug_selector(move || batch_debug.clone())
                                            .flex_none()
                                            .px_3()
                                            .py_1()
                                            .rounded(px(6.))
                                            .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                                            .text_size(px(11.))
                                            .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                                            .when(enabled, |element| {
                                                element.cursor(CursorStyle::PointingHand)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if line_mode {
                                                    this.request_selected_lines(cx);
                                                } else {
                                                    this.request_selected_hunks(cx);
                                                }
                                            }))
                                            .action_focus(
                                                &batch_focus,
                                                gpui::Role::Button,
                                                batch_label.clone(),
                                            )
                                            .when(!enabled, |element| {
                                                element.aria_description(batch_disabled_description)
                                            })
                                            .child(batch_label),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                body_children.push(
                    div()
                        .id("diff-scroll")
                        .debug_selector(|| "diff-scroll".into())
                        .role(gpui::Role::Group)
                        .aria_label(tf("diff.diff_for", &[("path", diff.path.as_str())]))
                        .aria_description(if hunk_action_supported {
                            format!(
                                "{}{}",
                                if line_count > 0 {
                                    format!("Selected changed lines: {line_count}. ")
                                } else {
                                    String::new()
                                },
                                "Press Tab or Shift plus Tab to move between controls. Use Up and Down to move between changed lines, Shift plus Up or Down to extend or shrink the selection, and Control or Command plus A to select all changed lines."
                            )
                        } else {
                            "Changed-line selection is not available for this diff.".to_owned()
                        })
                        .border_1()
                        .border_color(rgb(BORDER))
                        .focus(|style| style.border_color(rgb(ACCENT)))
                        .key_context("DiffLineSelection")
                        .track_focus(&self.diff_keyboard_focus)
                        .track_scroll(&self.diff_scroll_handle)
                        .on_action(cx.listener(|this, _: &DiffLinePrevious, _, cx| {
                            this.move_diff_line_selection(DiffLineDirection::Previous, false, cx)
                        }))
                        .on_action(cx.listener(|this, _: &DiffLineNext, _, cx| {
                            this.move_diff_line_selection(DiffLineDirection::Next, false, cx)
                        }))
                        .on_action(cx.listener(|this, _: &DiffLineExtendPrevious, _, cx| {
                            this.move_diff_line_selection(DiffLineDirection::Previous, true, cx)
                        }))
                        .on_action(cx.listener(|this, _: &DiffLineExtendNext, _, cx| {
                            this.move_diff_line_selection(DiffLineDirection::Next, true, cx)
                        }))
                        .on_action(cx.listener(|this, _: &DiffLineSelectAll, _, cx| {
                            this.select_all_diff_lines(cx)
                        }))
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_scroll()
                        .flex()
                        .flex_col()
                        .children(lines)
                        .into_any_element(),
                );
            }
        } else {
            body_children.push(
                div()
                    .p_5()
                    .text_color(rgb(MUTED))
                    .child(t("diff.loading"))
                    .into_any_element(),
            );
        }

        panel_style()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(header_left)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(mode_buttons),
                    ),
            )
            .children(body_children)
            .into_any_element()
    }

    fn render_conflict_details(
        &self,
        details: &ConflictDetailsView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().flex().flex_col().gap_3();
        let (notice, color, background, border) = if !details.worktree_present {
            (
                "The working tree file is missing. This is expected for some modify/delete conflicts; review the available index stages before marking resolved.",
                AMBER,
                0x2a2214,
                0x7a5a2f,
            )
        } else if details.worktree_has_conflict_markers {
            (
                "The working-tree file on disk still looks like it contains conflict markers (<<<<<<<, =======, >>>>>>>, or |||||||). Edit it below or in your own editor and remove every marker before marking it resolved. This notice reflects the file on disk, not unsaved editor text, and does not block the button.",
                AMBER,
                0x2a2214,
                0x7a5a2f,
            )
        } else {
            (
                "No conflict markers were detected in the working-tree copy on disk. Review the result before marking resolved; this notice reflects the file on disk, not unsaved editor text, and is only a heuristic.",
                MUTED,
                PANEL_ALT,
                BORDER,
            )
        };
        column = column.child(
            div()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(background))
                .p_3()
                .text_size(px(12.))
                .text_color(rgb(color))
                .whitespace_normal()
                .child(notice),
        );
        if let Some(pending) = self
            .pending_conflict_side
            .as_ref()
            .filter(|pending| pending.path == details.path)
        {
            column = column.child(self.render_conflict_side_confirmation(details, pending, cx));
        } else {
            column = column.child(self.render_conflict_side_actions(details, cx));
        }
        if Self::conflict_editor_editable(details) {
            column = column.child(self.render_conflict_editor(details, window, cx));
        } else {
            column = column.child(render_conflict_editor_unavailable(details));
        }
        if self.conflict_show_combined_diff {
            column = column.child(self.render_combined_conflict_diff(details));
        } else {
            column = column.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("INDEX STAGES (base = common ancestor, ours = current side, theirs = incoming side)"),
            );
            for kind in [
                ConflictStageViewKind::Base,
                ConflictStageViewKind::Ours,
                ConflictStageViewKind::Theirs,
            ] {
                let stage = details.stages.iter().find(|stage| stage.stage == kind);
                column = column.child(conflict_stage_section(kind, stage));
            }
        }

        div()
            .id("conflict-details")
            .debug_selector(|| "conflict-details".into())
            .flex_1()
            .min_h(px(0.))
            .overflow_scroll()
            .p_4()
            .child(column)
            .into_any_element()
    }

    fn render_conflict_editor(
        &self,
        details: &ConflictDetailsView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.conflict_editor_value.clone(),
                false,
                "Conflict file contents",
                window,
                cx,
            )
            .with_scroll_handle(self.conflict_editor_scroll.clone())
        });
        if self.conflict_editor_path.as_deref() != Some(details.path.as_str())
            || self.conflict_editor_baseline.is_none()
        {
            return div().into_any_element();
        }

        let editor_focus = editor.read(cx).focus_handle.clone();
        let editor_focused = editor_focus.is_focused(window);
        let dirty = self.unsaved_conflict_draft(cx);
        let enabled = !self.working;
        let pending = self
            .pending_conflict_save
            .as_ref()
            .filter(|pending| pending.path == details.path);
        let has_pending = pending.is_some();
        let save_enabled = enabled && dirty && !has_pending;
        let discard_enabled = enabled && dirty;
        let status_label = if has_pending {
            "AWAITING SAVE CONFIRMATION"
        } else if dirty {
            "UNSAVED DRAFT"
        } else {
            "MATCHES WORKTREE"
        };
        let status_color = if dirty { AMBER } else { MUTED };
        let save_focus = self.action_focus("action:save-conflict-draft", cx);
        let discard_focus = self.action_focus("action:discard-conflict-draft", cx);
        let save_disabled_description = if self.working {
            t("topbar.disabled_operation")
        } else if has_pending {
            "Disabled: confirm or cancel the pending save first."
        } else {
            "Disabled: edit the conflict file to create a draft first."
        };
        let discard_disabled_description = if self.working {
            t("topbar.disabled_operation")
        } else {
            "Disabled: there is no unsaved draft to discard."
        };
        let help = if !details.worktree_present {
            "The working-tree file is missing on disk. Text saved here creates the file. The Git index stays unmerged, so you must still select Mark resolved afterward."
        } else {
            "Edit the conflict text here. Save changes writes only the working-tree file on disk; the Git index stays unmerged, so you must still select Mark resolved afterward."
        };

        let editor_input = div()
            .id("conflict-editor-input")
            .debug_selector(|| "conflict-editor-input".into())
            .key_context("TextInput")
            .track_focus(&editor_focus)
            .role(gpui::Role::MultilineTextInput)
            .aria_label("Conflict editor")
            .map(standard_actions(editor.clone()))
            .on_action({
                let editor = editor.clone();
                move |_: &Enter, _window, cx| {
                    editor.update(cx, |editor, cx| editor.insert_newline(cx));
                }
            })
            .w_full()
            .h(px(180.))
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if editor_focused { ACCENT } else { BORDER }))
            .bg(rgb(INPUT_BG))
            .cursor(CursorStyle::IBeam)
            .track_scroll(&self.conflict_editor_scroll)
            .overflow_y_scroll()
            .line_height(px(18.))
            .text_size(px(12.))
            .font_family("Consolas")
            .text_color(rgb(TEXT))
            .child(editor.cached(StyleRefinement::default().w_full()));

        let save_button = div()
            .id("save-conflict-draft-button")
            .debug_selector(|| "save-conflict-draft-button".into())
            .flex_none()
            .px_3()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if save_enabled { ACCENT } else { BORDER }))
            .bg(rgb(if save_enabled { ACCENT_DARK } else { 0x1b2a3f }))
            .text_size(px(11.))
            .text_color(rgb(if save_enabled { 0xffffff } else { MUTED }))
            .when(save_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.request_save_conflict_draft(cx)))
            .action_focus(&save_focus, gpui::Role::Button, "Save changes")
            .when(!save_enabled, |element| {
                element.aria_description(save_disabled_description)
            })
            .child("Save changes");

        let discard_button = div()
            .id("discard-conflict-draft-button")
            .debug_selector(|| "discard-conflict-draft-button".into())
            .flex_none()
            .px_3()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .text_size(px(11.))
            .text_color(rgb(if discard_enabled { TEXT } else { MUTED }))
            .when(discard_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.discard_conflict_draft(cx)))
            .action_focus(&discard_focus, gpui::Role::Button, "Discard draft")
            .when(!discard_enabled, |element| {
                element.aria_description(discard_disabled_description)
            })
            .child("Discard draft");

        let mut section = div()
            .id("conflict-editor")
            .debug_selector(|| "conflict-editor".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(ACCENT))
                            .child("CONFLICT EDITOR"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "conflict-editor-status".into())
                            .text_size(px(10.))
                            .text_color(rgb(status_color))
                            .child(status_label),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(help),
            )
            .child(editor_input)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(save_button)
                    .child(discard_button),
            );
        if let Some(pending) = pending {
            section = section
                .child(self.render_conflict_save_confirmation(details, pending, enabled, cx));
        }
        section.into_any_element()
    }

    fn render_conflict_save_confirmation(
        &self,
        details: &ConflictDetailsView,
        pending: &PendingConflictSave,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cancel_focus = self.action_focus("action:cancel-save-conflict-draft", cx);
        let confirm_focus = self.action_focus("action:confirm-save-conflict-draft", cx);
        div()
            .id("conflict-save-confirmation")
            .debug_selector(|| "conflict-save-confirmation".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(0x7a5a2f))
            .bg(rgb(0x2a2214))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(format!("Save these edits to {}?", details.path)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(format!(
                        "This replaces the working-tree file on disk with the confirmed draft ({} bytes). External edits made since the draft was loaded will be overwritten. The Git index stays unmerged, so you must still review the file and select Mark resolved afterward.",
                        pending.text.len()
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cancel-save-conflict-draft")
                            .debug_selector(|| "cancel-save-conflict-draft".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_save_conflict_draft(cx)
                            }))
                            .action_focus(&cancel_focus, gpui::Role::Button, "Cancel save")
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id("confirm-save-conflict-draft")
                            .debug_selector(|| "confirm-save-conflict-draft".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_save_conflict_draft(cx)
                            }))
                            .action_focus(&confirm_focus, gpui::Role::Button, "Confirm save")
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child("Confirm save"),
                    ),
            )
            .into_any_element()
    }

    fn render_conflict_side_actions(
        &self,
        details: &ConflictDetailsView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ours_available = details
            .stages
            .iter()
            .any(|stage| stage.stage == ConflictStageViewKind::Ours);
        let theirs_available = details
            .stages
            .iter()
            .any(|stage| stage.stage == ConflictStageViewKind::Theirs);
        if !ours_available && !theirs_available {
            return div().into_any_element();
        }

        let draft_dirty = self.unsaved_conflict_draft(cx);
        let help = if draft_dirty {
            "TAKE SIDE: replace the working-tree file with one existing index stage. The index stays unmerged, and you must still select Mark resolved after reviewing it. Save or discard your conflict editor draft before taking a side."
        } else {
            "TAKE SIDE: replace the working-tree file with one existing index stage. The index stays unmerged, and you must still select Mark resolved after reviewing it."
        };
        let mut buttons = div().flex().items_center().gap_2();
        if ours_available {
            let focus = self.action_focus("action:take-ours", cx);
            buttons = buttons.child(take_conflict_side_button(
                "Take ours",
                ConflictStageViewKind::Ours,
                details.path.clone(),
                !self.working && !draft_dirty,
                &focus,
                cx,
            ));
        }
        if theirs_available {
            let focus = self.action_focus("action:take-theirs", cx);
            buttons = buttons.child(take_conflict_side_button(
                "Take theirs",
                ConflictStageViewKind::Theirs,
                details.path.clone(),
                !self.working && !draft_dirty,
                &focus,
                cx,
            ));
        }

        div()
            .id("conflict-side-actions")
            .debug_selector(|| "conflict-side-actions".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL_ALT))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(help),
            )
            .child(buttons)
            .into_any_element()
    }

    fn render_conflict_side_confirmation(
        &self,
        details: &ConflictDetailsView,
        pending: &PendingConflictSide,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = pending.stage.label();
        let stage_number = pending.stage.number();
        let enabled = !self.working;
        let cancel_focus = self.action_focus("action:cancel-take-conflict-side", cx);
        let confirm_focus = self.action_focus("action:confirm-take-conflict-side", cx);
        div()
            .id("take-conflict-side-confirmation")
            .debug_selector(|| "take-conflict-side-confirmation".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(0x7a5a2f))
            .bg(rgb(0x2a2214))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(format!("Take {label} for {}?", details.path)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(format!(
                        "This replaces the working-tree file with the {label} (stage {stage_number}) index content. Your current unresolved edits to this file will be lost. The Git index stays unmerged, so you must still review the file and select Mark resolved afterward."
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cancel-take-conflict-side")
                            .debug_selector(|| "cancel-take-conflict-side".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_take_conflict_side(cx)
                            }))
                            .action_focus(
                                &cancel_focus,
                                gpui::Role::Button,
                                "Cancel take side",
                            )
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id("confirm-take-conflict-side")
                            .debug_selector(|| "confirm-take-conflict-side".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                            .when(enabled, |element| {
                                element.cursor(CursorStyle::PointingHand)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_take_conflict_side(cx)
                            }))
                            .action_focus(
                                &confirm_focus,
                                gpui::Role::Button,
                                format!("Confirm take {label}"),
                            )
                            .when(!enabled, |element| {
                                element.aria_description(
                                    t("topbar.disabled_operation"),
                                )
                            })
                            .child(format!("Confirm take {label}")),
                    ),
            )
            .into_any_element()
    }

    fn render_combined_conflict_diff(&self, details: &ConflictDetailsView) -> AnyElement {
        let diff = &details.combined_diff;
        if diff.is_binary {
            return div()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("Git reports binary files differ for this conflict, so no combined text diff is available. Use Stages to inspect the file.")
                .into_any_element();
        }
        if diff.unmerged_path {
            return div()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("Git reports an unmerged path but produced no combined diff (common for modify/delete conflicts). Use Stages to review the available sides.")
                .into_any_element();
        }
        if diff.hunks.is_empty() {
            return div()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("Git produced no combined diff hunks for this path. Use Stages to review the index contents.")
                .into_any_element();
        }

        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            div()
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("COMBINED DIFF (git diff --cc). Prefix columns follow the combined parent order; a standard two-parent conflict shows ours then theirs.")
                .into_any_element(),
        );
        for hunk in &diff.hunks {
            rows.push(
                div()
                    .w_full()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x172338))
                    .text_color(rgb(0x79c0ff))
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .child(hunk.header.clone())
                    .into_any_element(),
            );
            for line in &hunk.lines {
                let (color, background) = combined_diff_line_colors(&line.prefix);
                rows.push(
                    div()
                        .w_full()
                        .flex_none()
                        .px_3()
                        .py(px(1.))
                        .bg(rgb(background))
                        .text_color(rgb(color))
                        .font_family("Consolas")
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .child(format!("{}{}", line.prefix, line.content))
                        .into_any_element(),
                );
            }
        }

        div()
            .id("combined-diff")
            .debug_selector(|| "combined-diff".into())
            .flex()
            .flex_col()
            .child(div().flex().flex_col().min_w_full().children(rows))
            .into_any_element()
    }

    fn render_commit_panel(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let files = self
            .repository
            .as_ref()
            .map(|repository| repository.files.as_slice())
            .unwrap_or(&[]);
        let staged = files
            .iter()
            .filter(|file| file.staged && !file.conflicted)
            .count();
        let conflicts = files.iter().filter(|file| file.conflicted).count();
        let operation_in_progress = self
            .repository
            .as_ref()
            .and_then(|repository| repository.operation);
        let unborn = self
            .repository
            .as_ref()
            .is_some_and(|repository| repository.branch.unborn);
        let message_editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.message_value.clone(),
                false,
                t("commit.placeholder"),
                window,
                cx,
            )
            .with_scroll_handle(self.message_editor_scroll.clone())
        });
        let message_focus = message_editor.read(cx).focus_handle.clone();
        let message_focused = message_focus.is_focused(window);
        let hint = if let Some(operation) = operation_in_progress {
            format!(
                "Finish or abort the {} from the operation banner before committing.",
                operation.label()
            )
        } else {
            commit_hint(staged, conflicts, self.amend && !unborn, unborn)
        };

        let message_field = div()
            .id("commit-message-input")
            .debug_selector(|| "commit-message-input".into())
            .key_context("TextInput")
            .track_focus(&message_focus)
            .role(gpui::Role::MultilineTextInput)
            .aria_label(t("commit.message_label"))
            .map(standard_actions(message_editor.clone()))
            .on_action({
                let editor = message_editor.clone();
                move |_: &Enter, _window, cx| {
                    editor.update(cx, |editor, cx| editor.insert_newline(cx));
                }
            })
            .w_full()
            .h(px(82.))
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if message_focused { ACCENT } else { BORDER }))
            .bg(rgb(INPUT_BG))
            .cursor(CursorStyle::IBeam)
            .track_scroll(&self.message_editor_scroll)
            .overflow_y_scroll()
            .line_height(px(20.))
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child(message_editor.cached(StyleRefinement::default().w_full()));

        let is_amend = self.amend && !unborn;
        let amend_color = if self.working || unborn || operation_in_progress.is_some() {
            MUTED
        } else {
            TEXT
        };
        let amend_focus = self.action_focus("action:amend-toggle", cx);
        let amend_disabled = self.working || unborn || operation_in_progress.is_some();
        let amend_disabled_description = if self.working {
            t("topbar.disabled_operation")
        } else if unborn {
            "Disabled: the first commit cannot be amended."
        } else {
            "Disabled: finish or abort the current operation first."
        };
        let commit_focus = self.action_focus("action:commit", cx);
        let commit_disabled_description = if self.working {
            t("topbar.disabled_operation")
        } else if operation_in_progress.is_some() {
            "Disabled: finish or abort the current operation first."
        } else if conflicts > 0 {
            "Disabled: resolve conflicted files before committing."
        } else if !self.amend && staged == 0 {
            "Disabled: stage files before committing."
        } else {
            "Disabled: this commit is not available."
        };
        let checkbox = div()
            .id("amend-toggle")
            .debug_selector(|| "amend-toggle".into())
            .flex()
            .items_center()
            .gap_2()
            .when(
                !self.working && !unborn && operation_in_progress.is_none(),
                |element| element.cursor(CursorStyle::PointingHand),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if this.working
                    || this
                        .repository
                        .as_ref()
                        .is_some_and(|repo| repo.branch.unborn || repo.operation.is_some())
                {
                    return;
                }
                this.amend = !this.amend;
                cx.notify();
            }))
            .action_focus(&amend_focus, gpui::Role::CheckBox, t("commit.amend_last"))
            .aria_toggled(if is_amend {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .when(amend_disabled, |element| {
                element.aria_description(amend_disabled_description)
            })
            .child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if is_amend { ACCENT } else { BORDER }))
                    .bg(rgb(if is_amend { ACCENT_DARK } else { INPUT_BG }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(0xffffff))
                    .child(if is_amend { "✓" } else { "" }),
            )
            .child(
                div()
                    .text_color(rgb(amend_color))
                    .child(t("commit.amend_last")),
            );

        let commit_enabled = !self.working
            && operation_in_progress.is_none()
            && conflicts == 0
            && (self.amend || staged > 0);
        let commit_label = if self.working {
            t("commit.working")
        } else if self.amend && !unborn {
            t("commit.amend_button")
        } else {
            t("commit.commit_button")
        };
        let commit_button = div()
            .id("commit-button")
            .debug_selector(|| "commit-button".into())
            .flex_none()
            .h(px(34.))
            .px_4()
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(rgb(if commit_enabled {
                ACCENT_DARK
            } else {
                0x1b2a3f
            }))
            .text_color(rgb(if commit_enabled { 0xffffff } else { MUTED }))
            .when(commit_enabled, |element| {
                element.cursor(CursorStyle::PointingHand)
            })
            .on_click(cx.listener(|this, _, _, cx| this.request_commit(cx)))
            .action_focus(&commit_focus, gpui::Role::Button, commit_label)
            .when(!commit_enabled, |element| {
                element.aria_description(commit_disabled_description)
            })
            .child(commit_label);

        panel_style()
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(muted_label(t("commit.heading")))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(if staged > 0 { GREEN } else { MUTED }))
                            .child(format!("{staged} staged")),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if conflicts > 0 || operation_in_progress.is_some() {
                        AMBER
                    } else {
                        MUTED
                    }))
                    .child(hint),
            )
            .child(muted_label(t("commit.message_heading")))
            .child(message_field)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .mt_1()
                    .child(checkbox)
                    .child(commit_button),
            )
            .into_any_element()
    }

    fn render_operation_banner(
        &self,
        operation: RepositoryOperationView,
        view: &RepositoryView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conflict_count = view.files.iter().filter(|file| file.conflicted).count();
        let label = operation.label();
        let title = operation_title(operation);
        let rebase_pause = (operation == RepositoryOperationView::Rebase)
            .then_some(view.rebase_pause.as_ref())
            .flatten();
        let pause_kind = rebase_pause.map(|pause| pause.kind);
        let commit_description =
            |pause: &ghd_contracts::RebasePauseView| match (&pause.commit_oid, &pause.subject) {
                (Some(oid), Some(subject)) => {
                    format!("commit {} \"{subject}\"", short_oid(oid))
                }
                (Some(oid), None) => format!("commit {}", short_oid(oid)),
                (None, Some(subject)) => format!("the commit with subject \"{subject}\""),
                (None, None) => "the current step".to_owned(),
            };
        let mut column = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(AMBER))
                        .child(format!("{title} in progress")),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(format!("{conflict_count} conflicted file(s)")),
                ),
        );
        if let Some(kind) = pause_kind
            && let Some(chip) = rebase_pause_chip(kind)
        {
            let slug = rebase_pause_slug(kind);
            column = column.child(
                div()
                    .id("rebase-pause-chip")
                    .debug_selector(move || format!("rebase-pause-{slug}"))
                    .flex_none()
                    .self_start()
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(0x7a5a2f))
                    .bg(rgb(0x1f1a12))
                    .text_size(px(10.))
                    .text_color(rgb(AMBER))
                    .child(chip),
            );
        }

        if let Some(pending) = self
            .pending_operation_control
            .filter(|pending| pending.operation() == operation)
        {
            column = column.child(self.render_operation_control_confirmation(pending, cx));
        } else {
            let conflict_detail = if conflict_count > 0 {
                format!(
                    "{conflict_count} conflicted file(s) remain. Resolve them in your editor, then use Mark resolved on each file. Continue requires no conflicts. Quit and Abort are available while conflicts remain, and Skip can discard the current step."
                )
            } else {
                format!(
                    "No conflicted files remain. Review staged changes, then Continue {label}, quit, or abort. Skip discards the current step."
                )
            };
            let detail = match (operation, pause_kind) {
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::Edit)) => {
                    let commit = rebase_pause
                        .map(commit_description)
                        .unwrap_or_else(|| "the current step".to_owned());
                    format!(
                        "Rebase is paused for edit at {commit}. Git has already applied this commit at HEAD and is waiting for you to amend it. Review or edit files with your editor, stage any changes, then Continue. Use Abort to return to the pre-rebase branch. Skip is hidden at edit stops because Git's --skip does not drop this commit."
                    )
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::Reword)) => {
                    let commit = rebase_pause
                        .map(commit_description)
                        .unwrap_or_else(|| "the current step".to_owned());
                    format!(
                        "Rebase is paused at a reword step for {commit}; Git's message editor did not finish. The editor below starts with Git's prepared message. Edit it and select Apply message & continue to replace only this commit's message (its tree and author stay unchanged) and resume. Skip is hidden at reword stops because Git's --skip does not drop this commit."
                    )
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::Squash)) => {
                    let commit = rebase_pause
                        .and_then(|pause| pause.commit_oid.as_deref())
                        .map(short_oid)
                        .map(|oid| format!("commit {oid}"))
                        .unwrap_or_else(|| "the current commit".to_owned());
                    format!(
                        "Rebase is paused at a squash step for {commit}; its changes are staged and Git's combined-message editor did not finish. Edit the prepared message below and select Apply message & continue to fold the staged changes into the previous commit with that message (the first commit's author is preserved) and resume. Lines starting with # are removed. Skip is hidden at squash stops because Git's --skip does not drop this commit."
                    )
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::FixupMessage)) => {
                    let commit = rebase_pause
                        .and_then(|pause| pause.commit_oid.as_deref())
                        .map(short_oid)
                        .map(|oid| format!("commit {oid}"))
                        .unwrap_or_else(|| "the current commit".to_owned());
                    format!(
                        "Rebase is paused at a fixup -c step for {commit}; its changes are staged and Git's message editor did not finish. The editor below starts with Git's prepared message for this commit (the previous commit's message is commented out). Edit it and select Apply message & continue to fold the staged changes into the previous commit with that message (the previous commit's author is preserved) and resume. Lines starting with # are removed. Skip is hidden at fixup -c stops because Git's --skip does not drop this commit."
                    )
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::Break)) => {
                    "Rebase is paused at a break instruction. Inspect the repository, then Continue to resume. Skip is hidden at break stops because Git's --skip acts like Continue here.".to_owned()
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::ExecFailed)) => {
                    let command = rebase_pause
                        .and_then(|pause| pause.subject.as_deref())
                        .map(|command| format!(" (`exec {command}`)"))
                        .unwrap_or_default();
                    format!(
                        "Rebase is paused because an exec command failed{command}. Git has already replayed the commits before this instruction. Inspect or fix the cause, then Continue to resume at the next todo instruction; Git does not rerun the failed exec command on Continue. Skip is hidden at exec failure stops."
                    )
                }
                (RepositoryOperationView::Rebase, Some(RebasePauseKindView::EmptyCommit)) => {
                    let commit = rebase_pause
                        .map(commit_description)
                        .unwrap_or_else(|| "the current step".to_owned());
                    format!(
                        "Rebase is stopped because {commit} became empty: there is no conflict and nothing staged to commit. Continue drops this empty commit and continues; Skip also drops it. Keep empty & continue creates an empty commit from the stopped commit's message and author, then resumes."
                    )
                }
                _ => conflict_detail,
            };
            let detail = if operation == RepositoryOperationView::Merge {
                detail
                    .replace(
                        ", and Skip can discard the current step",
                        ". Skip is not available for merge",
                    )
                    .replace(
                        " Skip discards the current step.",
                        " Skip is not available for merge.",
                    )
            } else {
                detail
            };
            column = column.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(0xc9d1d9))
                    .whitespace_normal()
                    .child(detail),
            );
            if let Some(kind) = pause_kind.filter(|kind| {
                matches!(
                    kind,
                    RebasePauseKindView::Reword
                        | RebasePauseKindView::Squash
                        | RebasePauseKindView::FixupMessage
                )
            }) {
                column = column.child(self.render_pause_message_editor(kind, window, cx));
            }
            let continue_enabled = !self.working && conflict_count == 0;
            let action_enabled = !self.working;
            let continue_label = if pause_kind.is_some_and(|kind| {
                matches!(
                    kind,
                    RebasePauseKindView::Reword
                        | RebasePauseKindView::Squash
                        | RebasePauseKindView::FixupMessage
                )
            }) {
                "Apply message & continue".to_owned()
            } else {
                format!("Continue {label}")
            };
            let continue_id = format!("continue-{label}-button");
            let continue_debug = continue_id.clone();
            let skip_id = format!("skip-{label}-button");
            let skip_debug = skip_id.clone();
            let quit_id = format!("quit-{label}-button");
            let quit_debug = quit_id.clone();
            let abort_id = format!("abort-{label}-button");
            let abort_debug = abort_id.clone();
            let continue_focus = self.action_focus(&format!("action:{continue_id}"), cx);
            let keep_empty_focus = self.action_focus("action:keep-empty-rebase", cx);
            let skip_focus = self.action_focus(&format!("action:{skip_id}"), cx);
            let quit_focus = self.action_focus(&format!("action:{quit_id}"), cx);
            let abort_focus = self.action_focus(&format!("action:{abort_id}"), cx);
            let action_disabled_description = t("topbar.disabled_operation");
            let continue_disabled_description = if self.working {
                action_disabled_description
            } else {
                "Disabled: resolve all conflicted files before continuing."
            };
            let mut actions = div().flex().flex_wrap().items_center().gap_2().child(
                div()
                    .id(continue_id)
                    .debug_selector(move || continue_debug.clone())
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded(px(6.))
                    .bg(rgb(if continue_enabled {
                        ACCENT_DARK
                    } else {
                        0x1b2a3f
                    }))
                    .text_size(px(11.))
                    .text_color(rgb(if continue_enabled { 0xffffff } else { MUTED }))
                    .when(continue_enabled, |element| {
                        element.cursor(CursorStyle::PointingHand)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.request_continue_operation(cx)))
                    .action_focus(&continue_focus, gpui::Role::Button, continue_label.clone())
                    .when(!continue_enabled, |element| {
                        element.aria_description(continue_disabled_description)
                    })
                    .child(continue_label),
            );
            if pause_kind == Some(RebasePauseKindView::EmptyCommit) {
                let keep_enabled = !self.working;
                actions = actions.child(
                    div()
                        .id("keep-empty-rebase-button")
                        .debug_selector(|| "keep-empty-rebase-button".into())
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(0x2f6f4f))
                        .bg(rgb(0x173524))
                        .text_size(px(11.))
                        .text_color(rgb(if keep_enabled { GREEN } else { MUTED }))
                        .when(keep_enabled, |element| {
                            element.cursor(CursorStyle::PointingHand)
                        })
                        .on_click(
                            cx.listener(|this, _, _, cx| this.request_keep_empty_rebase_commit(cx)),
                        )
                        .action_focus(
                            &keep_empty_focus,
                            gpui::Role::Button,
                            "Keep empty & continue",
                        )
                        .when(!keep_enabled, |element| {
                            element.aria_description(action_disabled_description)
                        })
                        .child("Keep empty & continue"),
                );
            }
            if operation != RepositoryOperationView::Merge
                && pause_kind.is_none_or(rebase_pause_allows_skip)
            {
                actions = actions.child(
                    div()
                        .id(skip_id)
                        .debug_selector(move || skip_debug.clone())
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(0x7a5a2f))
                        .bg(rgb(PANEL_ALT))
                        .text_size(px(11.))
                        .text_color(rgb(if action_enabled { AMBER } else { MUTED }))
                        .when(action_enabled, |element| {
                            element.cursor(CursorStyle::PointingHand)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_skip_operation_confirmation(cx)
                        }))
                        .action_focus(
                            &skip_focus,
                            gpui::Role::Button,
                            format!("Skip {label} step"),
                        )
                        .when(!action_enabled, |element| {
                            element.aria_description(action_disabled_description)
                        })
                        .child(format!("Skip {label} step")),
                );
            }
            actions = actions
                .child(
                    div()
                        .id(quit_id)
                        .debug_selector(move || quit_debug.clone())
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(0x7a5a2f))
                        .bg(rgb(PANEL_ALT))
                        .text_size(px(11.))
                        .text_color(rgb(if action_enabled { AMBER } else { MUTED }))
                        .when(action_enabled, |element| {
                            element.cursor(CursorStyle::PointingHand)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_quit_operation_confirmation(cx)
                        }))
                        .action_focus(&quit_focus, gpui::Role::Button, format!("Quit {label}"))
                        .when(!action_enabled, |element| {
                            element.aria_description(action_disabled_description)
                        })
                        .child(format!("Quit {label}")),
                )
                .child(
                    div()
                        .id(abort_id)
                        .debug_selector(move || abort_debug.clone())
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(0x7a3036))
                        .bg(rgb(0x21151a))
                        .text_size(px(11.))
                        .text_color(rgb(if action_enabled { RED } else { MUTED }))
                        .when(action_enabled, |element| {
                            element.cursor(CursorStyle::PointingHand)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_abort_operation_confirmation(cx)
                        }))
                        .action_focus(&abort_focus, gpui::Role::Button, format!("Abort {label}"))
                        .when(!action_enabled, |element| {
                            element.aria_description(action_disabled_description)
                        })
                        .child(format!("Abort {label}")),
                );
            column = column.child(actions);
        }

        div()
            .id("operation-banner")
            .debug_selector(|| "operation-banner".into())
            .flex_none()
            .mx_4()
            .mt_3()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(0x7a5a2f))
            .bg(rgb(0x2a2214))
            .child(column)
            .into_any_element()
    }

    fn render_pause_message_editor(
        &self,
        kind: RebasePauseKindView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (heading, description, input_id) = match kind {
            RebasePauseKindView::Squash => (
                "SQUASH MESSAGE",
                "Applying the message folds the staged squash changes into the previous commit and preserves that commit's author. Lines starting with # are removed.",
                "squash-message-input",
            ),
            RebasePauseKindView::FixupMessage => (
                "FIXUP MESSAGE",
                "Applying the message folds the staged fixup -c changes into the previous commit and preserves that commit's author. Git's prepared message starts from this commit's message; lines starting with # are removed.",
                "fixup-message-input",
            ),
            _ => (
                "REWORD MESSAGE",
                "Only the commit message is replaced. The commit's tree and author are preserved.",
                "reword-message-input",
            ),
        };
        let editor = window.use_state(cx, |window, cx| {
            Editor::over(
                self.reword_message_value.clone(),
                false,
                t("commit.message_label"),
                window,
                cx,
            )
            .with_scroll_handle(self.reword_message_editor_scroll.clone())
        });
        let focus_handle = editor.read(cx).focus_handle.clone();
        let focused = focus_handle.is_focused(window);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted_label(heading))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(description),
            )
            .child(
                div()
                    .id(input_id)
                    .debug_selector(move || input_id.into())
                    .key_context("TextInput")
                    .track_focus(&focus_handle)
                    .role(gpui::Role::MultilineTextInput)
                    .aria_label(heading)
                    .map(standard_actions(editor.clone()))
                    .on_action({
                        let editor = editor.clone();
                        move |_: &Enter, _, cx| {
                            editor.update(cx, |editor, cx| editor.insert_newline(cx));
                        }
                    })
                    .w_full()
                    .h(px(96.))
                    .p_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(if focused { ACCENT } else { BORDER }))
                    .bg(rgb(INPUT_BG))
                    .cursor(CursorStyle::IBeam)
                    .track_scroll(&self.reword_message_editor_scroll)
                    .overflow_y_scroll()
                    .line_height(px(18.))
                    .text_size(px(13.))
                    .text_color(rgb(TEXT))
                    .child(editor.cached(StyleRefinement::default().w_full())),
            )
            .into_any_element()
    }

    fn render_operation_control_confirmation(
        &self,
        pending: PendingOperationControl,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let operation = pending.operation();
        let label = operation.label();
        let action = pending.action_label();
        let cancel_id = format!("cancel-{action}-{label}");
        let cancel_debug = cancel_id.clone();
        let confirm_id = format!("confirm-{action}-{label}");
        let confirm_debug = confirm_id.clone();
        let cancel_focus = self.action_focus(&format!("action:{cancel_id}"), cx);
        let confirm_focus = self.action_focus(&format!("action:{confirm_id}"), cx);
        let (heading, detail, confirm_label, confirm_color) = match pending {
            PendingOperationControl::Abort(_) => (
                format!("Abort the current {label}?"),
                format!(
                    "Abort the current {label} and restore the pre-operation working tree? Conflict resolution progress will be lost."
                ),
                "Confirm abort",
                0x8b2c2c,
            ),
            PendingOperationControl::Skip(_) => {
                let detail = match operation {
                    RepositoryOperationView::Rebase => {
                        "Git will discard the conflict state for this patch, skip the current patch, and continue replaying the remaining commits. Your conflict edits may be lost, and Git may pause again on a later conflict."
                    }
                    RepositoryOperationView::CherryPick => {
                        "Git will discard this cherry-pick's conflict state and skip the current commit, continuing with any remaining commits. The skipped commit's changes are not applied to the current branch."
                    }
                    RepositoryOperationView::Revert => {
                        "Git will discard this revert's conflict state and skip the current step, continuing with any remaining commits. The skipped commit is not reverted."
                    }
                    RepositoryOperationView::Merge => {
                        "Skip is not available for merge. Cancel and choose Continue or Abort."
                    }
                };
                (
                    format!("Skip the current {label} step?"),
                    detail.to_owned(),
                    "Confirm skip",
                    ACCENT_DARK,
                )
            }
            PendingOperationControl::Quit(_) => {
                let detail = match operation {
                    RepositoryOperationView::Merge => {
                        "Quit forgets the merge in progress but leaves the index and working tree exactly as they are, including conflicts. The branch and HEAD are unchanged, but this app will no longer offer Continue or Abort. You will need to finish or recover with Git CLI."
                    }
                    RepositoryOperationView::Rebase => {
                        "Quit stops tracking the rebase but does not restore the original branch. HEAD remains where it is (usually detached), and the index and working tree are left unchanged, including conflicts. This app will no longer offer Continue or Abort; you must recover the branch with Git."
                    }
                    RepositoryOperationView::CherryPick => {
                        "Quit forgets the cherry-pick in progress but leaves the current branch, index, and working tree unchanged, including conflicts or staged changes. This app will no longer offer Continue or Abort; recover or finish with Git CLI."
                    }
                    RepositoryOperationView::Revert => {
                        "Quit forgets the revert in progress but leaves the current branch, index, and working tree unchanged, including conflicts or staged changes. This app will no longer offer Continue or Abort; recover or finish with Git CLI."
                    }
                };
                (
                    format!("Quit the current {label}?"),
                    detail.to_owned(),
                    "Confirm quit",
                    0x8b5a2c,
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(heading),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(cancel_id)
                            .debug_selector(move || cancel_debug.clone())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.cancel_operation_control(cx)),
                            )
                            .action_focus(
                                &cancel_focus,
                                gpui::Role::Button,
                                format!("Cancel {action} {label}"),
                            )
                            .when(self.working, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id(confirm_id)
                            .debug_selector(move || confirm_debug.clone())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(confirm_color))
                            .text_size(px(11.))
                            .text_color(rgb(0xffffff))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.confirm_operation_control(cx)),
                            )
                            .action_focus(&confirm_focus, gpui::Role::Button, confirm_label)
                            .when(self.working, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(confirm_label),
                    ),
            )
            .into_any_element()
    }

    fn render_start_operation_confirmation(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(pending) = self.pending_operation_start.as_ref() else {
            return div().into_any_element();
        };
        let current = self
            .repository
            .as_ref()
            .and_then(|repository| repository.branch.head.clone())
            .unwrap_or_else(|| "the current branch".to_owned());
        let (heading, detail) = match pending {
            PendingOperationStart::Rebase {
                branch_full_name,
                empty_mode,
            } => {
                let target = branch_full_name
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch_full_name);
                let empty_note = rebase_empty_mode_confirmation(*empty_mode);
                (
                    "Rebase the current branch?",
                    format!(
                        "Rebase {current} onto {target}? Commits on {current} are replayed onto {target}, which rewrites history. {empty_note} If Git pauses on conflicts, use the operation banner to Continue, Skip, Quit, or Abort."
                    ),
                )
            }
            PendingOperationStart::CherryPick {
                commit_oid,
                allow_empty,
            } => {
                let short = short_oid(commit_oid);
                let subject = self
                    .history
                    .iter()
                    .find(|commit| commit.oid == *commit_oid)
                    .map(|commit| commit.subject.clone())
                    .unwrap_or_else(|| "(commit no longer listed)".to_owned());
                let allow_empty_note = if *allow_empty {
                    " Git will receive --allow-empty, so a commit that was already empty is preserved instead of rejected."
                } else {
                    ""
                };
                (
                    "Cherry-pick this commit?",
                    format!(
                        "Cherry-pick {short} \"{subject}\" into {current}?{allow_empty_note} If Git pauses on conflicts, use the operation banner to Continue, Skip, Quit, or Abort."
                    ),
                )
            }
            PendingOperationStart::CherryPickRange {
                commit_oids,
                allow_empty,
            } => {
                let count = commit_oids.len();
                let oldest = commit_oids
                    .first()
                    .map(|oid| short_oid(oid))
                    .unwrap_or_else(|| "(unknown)".to_owned());
                let newest = commit_oids
                    .last()
                    .map(|oid| short_oid(oid))
                    .unwrap_or_else(|| "(unknown)".to_owned());
                let allow_empty_note = if *allow_empty {
                    " Git will receive --allow-empty so commits that were already empty are preserved."
                } else {
                    ""
                };
                (
                    "Cherry-pick this commit range?",
                    format!(
                        "Cherry-pick {count} commits into {current}, oldest to newest ({oldest} → {newest})? Git applies each commit in sequence and may pause on a conflict.{allow_empty_note} Use the operation banner's Continue, Skip, Quit, or Abort then."
                    ),
                )
            }
            PendingOperationStart::Revert { commit_oid } => {
                let short = short_oid(commit_oid);
                let subject = self
                    .history
                    .iter()
                    .find(|commit| commit.oid == *commit_oid)
                    .map(|commit| commit.subject.clone())
                    .unwrap_or_else(|| "(commit no longer listed)".to_owned());
                (
                    "Revert this commit?",
                    format!(
                        "Create a revert commit for {short} \"{subject}\" on {current}? If Git pauses on conflicts, use the operation banner to Continue, Skip, Quit, or Abort."
                    ),
                )
            }
        };
        let enabled = !self.working;
        let cancel_focus = self.action_focus("action:cancel-start-operation", cx);
        let confirm_focus = self.action_focus("action:confirm-start-operation", cx);
        div()
            .id("start-operation-confirmation")
            .debug_selector(|| "start-operation-confirmation".into())
            .flex_none()
            .mx_4()
            .mt_3()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(0x7a5a2f))
            .bg(rgb(0x2a2214))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(AMBER))
                    .child(heading),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(0xffdcd7))
                    .whitespace_normal()
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cancel-start-operation")
                            .debug_selector(|| "cancel-start-operation".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL_ALT))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_start_operation(cx)))
                            .action_focus(
                                &cancel_focus,
                                gpui::Role::Button,
                                "Cancel start operation",
                            )
                            .when(!enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child(t("common.cancel")),
                    )
                    .child(
                        div()
                            .id("confirm-start-operation")
                            .debug_selector(|| "confirm-start-operation".into())
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(if enabled { ACCENT_DARK } else { 0x1b2a3f }))
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
                            .when(enabled, |element| element.cursor(CursorStyle::PointingHand))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.confirm_start_operation(cx)),
                            )
                            .action_focus(&confirm_focus, gpui::Role::Button, "Confirm operation")
                            .when(!enabled, |element| {
                                element.aria_description(t("topbar.disabled_operation"))
                            })
                            .child("Confirm operation"),
                    ),
            )
            .into_any_element()
    }

    fn render_language_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut group = div()
            .id("language-switcher")
            .flex()
            .items_center()
            .gap_1()
            .role(gpui::Role::Group)
            .aria_label(t("language.choose"));
        for locale in Locale::ALL {
            let active = self.locale == locale;
            let focus = self.action_focus(&language_option_focus_key(locale), cx);
            group = group.child(
                div()
                    .id(ElementId::Name(
                        format!("language-option-{}", locale.tag()).into(),
                    ))
                    .debug_selector(move || format!("language-option-{}", locale.tag()))
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(if active { ACCENT } else { 0x1c2836 }))
                    .bg(rgb(if active { 0x16283f } else { 0x0b1118 }))
                    .text_size(px(11.))
                    .text_color(rgb(if active { TEXT } else { MUTED }))
                    .when(!active, |element| element.cursor(CursorStyle::PointingHand))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_locale(locale, cx)))
                    .action_focus(&focus, gpui::Role::Button, locale.native_name())
                    .aria_selected(active)
                    .child(locale.native_name()),
            );
        }
        group.into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_none()
            .h(px(30.))
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(0x0b1118))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(rgb(if self.error.is_some() { RED } else { MUTED }))
                    .child(self.status_message.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(self.render_language_switcher(cx))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(if self.working { AMBER } else { GREEN }))
                            .child(if self.working {
                                t("common.working")
                            } else {
                                "GPUI · NATIVE · GIT CLI"
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn selectable_diff_lines_in(diff: &FileDiffView) -> Vec<DiffLineSelection> {
    diff.hunks
        .iter()
        .enumerate()
        .flat_map(|(hunk_index, hunk)| {
            hunk.lines
                .iter()
                .enumerate()
                .filter(|(_, line)| {
                    matches!(
                        line.kind,
                        DiffLineKindView::Addition | DiffLineKindView::Deletion
                    )
                })
                .map(move |(line_index, _)| DiffLineSelection {
                    hunk_index,
                    line_index,
                })
        })
        .collect()
}

/// The diff scroll view renders one child for each hunk header plus one child
/// for every diff line. Convert a selected diff coordinate to that child index
/// so keyboard movement can scroll the target row into view.
fn diff_line_scroll_index(diff: &FileDiffView, target: DiffLineSelection) -> Option<usize> {
    let hunk = diff.hunks.get(target.hunk_index)?;
    if target.line_index >= hunk.lines.len() {
        return None;
    }
    let mut index = 0;
    for (hunk_index, hunk) in diff.hunks.iter().enumerate() {
        index += 1; // hunk header row
        if hunk_index == target.hunk_index {
            return Some(index + target.line_index);
        }
        index += hunk.lines.len();
    }
    None
}

fn render_error_banner(error: &UiError) -> AnyElement {
    let mut column = div().flex().flex_col().gap_1().child(
        div().flex().items_center().gap_2().child(
            div()
                .text_color(rgb(RED))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(format!("{}  ·  {}", error.code, error.message)),
        ),
    );
    if let Some(recovery) = &error.recovery {
        column = column.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(0xc9d1d9))
                .child(recovery.clone()),
        );
    }
    div()
        .flex_none()
        .mx_4()
        .mt_3()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(0x5b2a2f))
        .bg(rgb(0x2a1518))
        .child(column)
        .into_any_element()
}

fn render_inline_error(error: &UiError) -> AnyElement {
    let mut column = div().p_4().flex().flex_col().gap_1().child(
        div()
            .text_color(rgb(RED))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(error.message.clone()),
    );
    if let Some(recovery) = &error.recovery {
        column = column.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(0xc9d1d9))
                .child(recovery.clone()),
        );
    }
    column
        .child(
            div()
                .text_size(px(10.))
                .text_color(rgb(MUTED))
                .child(error.code.clone()),
        )
        .into_any_element()
}

impl Render for DesktopApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)));
        root = root.child(self.render_top_bar(window, cx));
        if let Some(error) = &self.error {
            root = root.child(render_error_banner(error));
        }
        if self.pending_operation_start.is_some() {
            root = root.child(self.render_start_operation_confirmation(cx));
        }
        if let Some(view) = self.repository.as_ref()
            && let Some(operation) = view.operation
        {
            root = root.child(self.render_operation_banner(operation, view, window, cx));
        }
        if let Some(editor) = self.rebase_todo_editor.as_ref() {
            root = root.child(self.render_rebase_todo_editor(editor, window, cx));
        } else {
            root = root.child(self.render_body(window, cx));
        }
        root = root.child(self.render_status_bar(cx));
        if self.repository_switcher_open {
            root = root.child(
                deferred(
                    div()
                        .id("repository-switcher-backdrop")
                        .debug_selector(|| "repository-switcher-backdrop".into())
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .occlude()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _, _, cx| this.close_repository_switcher(cx)),
                        ),
                )
                .with_priority(5),
            );
        }
        root
    }
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, None),
        KeyBinding::new("delete", Delete, None),
        KeyBinding::new("left", Left, None),
        KeyBinding::new("right", Right, None),
        KeyBinding::new("home", Home, None),
        KeyBinding::new("end", End, None),
        KeyBinding::new("enter", Enter, None),
        KeyBinding::new("cmd-v", Paste, None),
        KeyBinding::new("ctrl-v", Paste, None),
        KeyBinding::new("up", DiffLinePrevious, Some("DiffLineSelection")),
        KeyBinding::new("down", DiffLineNext, Some("DiffLineSelection")),
        KeyBinding::new(
            "shift-up",
            DiffLineExtendPrevious,
            Some("DiffLineSelection"),
        ),
        KeyBinding::new("shift-down", DiffLineExtendNext, Some("DiffLineSelection")),
        KeyBinding::new("ctrl-a", DiffLineSelectAll, Some("DiffLineSelection")),
        KeyBinding::new("cmd-a", DiffLineSelectAll, Some("DiffLineSelection")),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new(
            "escape",
            CloseRepositorySwitcher,
            Some("RepositorySwitcher"),
        ),
    ]);
    // FocusNext/FocusPrevious are normally handled by the root view's
    // `on_action` handlers. When an activated control unmounts itself
    // (Confirm discard, Start interactive rebase, ...) GPUI dispatches the
    // next action from the window root instead, which bypasses the root view,
    // so Tab would appear dead. This global listener only runs when no window
    // handler consumed the action and moves focus once the effect cycle has
    // settled, which is enough to recover the next tab stop.
    cx.on_action(|_: &FocusNext, cx: &mut App| {
        let Some(window) = cx
            .active_window()
            .or_else(|| cx.windows().into_iter().next())
        else {
            return;
        };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| window.focus_next(cx));
        });
    });
    cx.on_action(|_: &FocusPrevious, cx: &mut App| {
        let Some(window) = cx
            .active_window()
            .or_else(|| cx.windows().into_iter().next())
        else {
            return;
        };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| window.focus_prev(cx));
        });
    });
    bind_text_editor_keys(cx);
}

/// Per-user directory holding the registry database and the single-instance
/// endpoint (`%LOCALAPPDATA%\Desktop Rust` on Windows,
/// `~/Library/Application Support/Desktop Rust` on macOS, XDG data home
/// elsewhere).
fn application_data_dir() -> Option<PathBuf> {
    let data_dir = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
        })
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".local").join("share"))
            })
    }?;
    Some(data_dir.join(REGISTRY_APP_DIR_NAME))
}

fn registry_database_path() -> Option<PathBuf> {
    application_data_dir().map(|directory| directory.join(REGISTRY_FILE_NAME))
}

fn saved_repository_path(registry: &Registry) -> Result<Option<PathBuf>, RegistryError> {
    if let Some(raw) = registry.get_preference(REGISTRY_LAST_REPOSITORY_KEY)?
        && let Ok(id) = raw.parse::<i64>()
        && let Some(record) = registry.get_repository(RepositoryId::from_raw(id))?
    {
        return Ok(Some(record.path));
    }
    Ok(registry
        .list_repositories()?
        .into_iter()
        .next()
        .map(|record| record.path))
}

fn choose_initial_repository(
    explicit_path: Option<String>,
    restored_path: Option<PathBuf>,
    current_dir: Option<PathBuf>,
) -> (String, bool) {
    let auto_open = explicit_path.is_some() || restored_path.is_some();
    let initial_path = explicit_path
        .or_else(|| restored_path.map(|path| path.to_string_lossy().into_owned()))
        .or_else(|| current_dir.map(|path| path.to_string_lossy().into_owned()))
        .unwrap_or_default();
    (initial_path, auto_open)
}

fn main() {
    let explicit_path = std::env::args().nth(1);
    // Claim the single-instance endpoint before opening the registry. A
    // secondary launch hands its optional repository path to the existing
    // process and exits without touching SQLite or Git.
    let primary_instance = match application_data_dir() {
        Some(data_dir) => {
            let message = InstanceMessage::from_cli(explicit_path.as_deref());
            match single_instance::acquire(&data_dir, message) {
                Ok(Startup::Primary(primary)) => Some(Arc::new(primary)),
                Ok(Startup::Secondary) => return,
                Err(error) => {
                    eprintln!("single-instance coordination unavailable: {error}");
                    None
                }
            }
        }
        None => None,
    };
    let (registry, mut registry_error) = match registry_database_path() {
        Some(path) => match Registry::open(&path) {
            Ok(registry) => (Some(registry), None),
            Err(error) => (
                None,
                Some(format!(
                    "Could not open the repository registry at {}: {error}",
                    path.display()
                )),
            ),
        },
        None => (
            None,
            Some(
                "Could not determine the application data directory for the repository registry."
                    .to_owned(),
            ),
        ),
    };
    let mut restored_path = None;
    if explicit_path.is_none()
        && let Some(registry) = registry.as_ref()
    {
        match saved_repository_path(registry) {
            Ok(Some(path)) if path.is_dir() => restored_path = Some(path),
            Ok(_) => {}
            Err(error) => {
                registry_error = Some(format!("Could not read the saved repositories: {error}"));
            }
        }
    }
    let (initial_path, auto_open) =
        choose_initial_repository(explicit_path, restored_path, std::env::current_dir().ok());
    let startup_locale = registry
        .as_ref()
        .and_then(|registry| {
            registry
                .get_preference(LOCALE_PREFERENCE_KEY)
                .ok()
                .flatten()
        })
        .and_then(|tag| Locale::from_tag(&tag))
        .unwrap_or_else(detect_system_locale);
    set_locale(startup_locale);

    application().run(move |cx: &mut App| {
        bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1380.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1000.), px(680.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Desktop Rust".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let app =
                    cx.new(|cx| DesktopApp::new_with_registry(window, cx, initial_path, registry));
                if let Some(primary) = primary_instance {
                    app.update(cx, |app, cx| app.start_single_instance_polling(primary, cx));
                }
                if let Some(error) = registry_error {
                    app.update(cx, |app, cx| {
                        app.error = Some(UiError::local(
                            "registry_unavailable",
                            error,
                            REGISTRY_UNAVAILABLE_RECOVERY,
                        ));
                        app.status_message =
                            "Repository registry unavailable; continuing without saved repositories."
                                .into();
                        cx.notify();
                    });
                }
                if auto_open {
                    app.update(cx, |app, cx| app.open_repository(cx));
                }
                app
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use gpui::{ClipboardItem, Modifiers, TestAppContext, VisualTestContext};

    struct GitFixture {
        directory: tempfile::TempDir,
    }

    impl GitFixture {
        fn new() -> Self {
            let repository = Self {
                directory: tempfile::tempdir().expect("create temporary repository directory"),
            };
            repository.git(&["init", "-q", "-b", "main"]);
            repository.git(&["config", "user.name", "Test User"]);
            repository.git(&["config", "user.email", "test@example.invalid"]);
            repository.git(&["config", "core.autocrlf", "false"]);
            repository
        }

        fn path(&self) -> &Path {
            self.directory.path()
        }

        fn git(&self, args: &[&str]) -> String {
            let output = Command::new("git")
                .current_dir(self.path())
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("Git must be runnable for this test");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }

        fn git_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
            let mut command = Command::new("git");
            command
                .current_dir(self.path())
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0");
            for (name, value) in envs {
                command.env(name, value);
            }
            command
                .output()
                .expect("Git must be runnable for this test")
        }

        fn git_expect_failure(&self, args: &[&str]) {
            let output = Command::new("git")
                .current_dir(self.path())
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("Git must be runnable for this test");
            assert!(
                !output.status.success(),
                "git {args:?} should have paused on a conflict: {}",
                String::from_utf8_lossy(&output.stdout)
            );
        }

        fn write(&self, relative_path: &str, contents: &str) {
            let path = self.path().join(relative_path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create fixture subdirectory");
            }
            fs::write(path, contents).expect("write fixture file");
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", message]);
        }

        fn head_oid(&self) -> String {
            self.git(&["rev-parse", "HEAD"])
        }
    }

    fn modified_repository() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("tracked.txt", "one\n");
        repository.commit("initial commit");
        repository.write("tracked.txt", "two\n");
        repository
    }

    /// Asserts that two spellings name the same directory. Git may report a canonical path
    /// (for example the long profile name) while the test harness holds an 8.3 short spelling;
    /// both refer to the same repository even though their raw path text differs on Windows.
    fn assert_same_canonical_path(actual: &Path, expected: &Path, message: &str) {
        let actual = fs::canonicalize(actual)
            .unwrap_or_else(|error| panic!("could not canonicalize {actual:?}: {error}"));
        let expected = fs::canonicalize(expected)
            .unwrap_or_else(|error| panic!("could not canonicalize {expected:?}: {error}"));
        assert_eq!(actual, expected, "{message}");
    }

    fn conflicted_merge_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("conflict.txt", "base\n");
        repository.commit("initial commit");
        repository.git(&["checkout", "-q", "-b", "feature/conflict"]);
        repository.write("conflict.txt", "feature\n");
        repository.commit("feature change");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("conflict.txt", "main\n");
        repository.commit("main change");
        repository
    }

    fn binary_conflicted_merge_fixture() -> GitFixture {
        let repository = GitFixture::new();
        fs::write(repository.path().join("bin.dat"), b"\0base\xff").expect("write base binary");
        repository.commit("initial binary commit");
        repository.git(&["checkout", "-q", "-b", "feature/conflict"]);
        fs::write(repository.path().join("bin.dat"), b"\0feature\xff")
            .expect("write feature binary");
        repository.commit("feature binary change");
        repository.git(&["checkout", "-q", "main"]);
        fs::write(repository.path().join("bin.dat"), b"\0main\xff").expect("write main binary");
        repository.commit("main binary change");
        repository
    }

    fn rebase_conflict_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("conflict.txt", "base\n");
        repository.commit("initial commit");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("conflict.txt", "feature one\n");
        repository.commit("feature one");
        repository.write("conflict.txt", "feature two\n");
        repository.commit("feature two");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("conflict.txt", "main\n");
        repository.commit("main change");
        repository.git(&["checkout", "-q", "feature"]);
        repository.git_expect_failure(&["rebase", "main"]);
        repository
    }

    fn rebase_stack_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        for index in 1..=3 {
            repository.write(
                &format!("feature-{index}.txt"),
                &format!("feature {index}\n"),
            );
            repository.commit(&format!("feature {index}"));
        }
        repository.git(&["checkout", "-q", "main"]);
        repository.write("main.txt", "main\n");
        repository.commit("main change");
        repository.git(&["checkout", "-q", "feature"]);
        repository
    }

    fn start_interactive_rebase_ui(
        repository: &GitFixture,
        shell_line: &str,
        editor: &str,
    ) -> std::process::Output {
        let script = repository
            .path()
            .join(".git")
            .join("ghd-test-sequence-editor.sh");
        fs::write(&script, format!("#!/bin/sh\n{shell_line}\n"))
            .expect("write sequence editor script");
        let sequence_editor = format!("sh \"{}\"", script.to_string_lossy().replace('\\', "/"));
        repository.git_with_env(
            &["rebase", "-i", "main"],
            &[
                ("GIT_SEQUENCE_EDITOR", sequence_editor.as_str()),
                ("GIT_EDITOR", editor),
            ],
        )
    }

    /// Rewrites the first todo line's `pick` action. The script avoids `sed -i` because its
    /// in-place syntax differs between GNU and BSD (macOS) userlands.
    fn rewrite_first_todo_action(action: &str) -> String {
        format!(
            "awk 'NR == 1 {{ sub(/^pick /, \"{action} \") }} {{ print }}' \"$1\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\""
        )
    }

    /// Inserts a standalone `break` after the first todo line, portably for Git Bash and macOS.
    fn insert_break_after_first_todo() -> String {
        "awk 'NR == 1 { print; print \"break\"; next } { print }' \"$1\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\""
            .to_owned()
    }

    fn rebase_empty_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("file.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("file.txt", "upstream\n");
        repository.commit("feature same change");
        repository.write("later.txt", "later\n");
        repository.commit("feature later");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("file.txt", "upstream\n");
        repository.commit("main same change");
        repository.git(&["checkout", "-q", "feature"]);
        repository
    }

    fn hunk_stage_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        let mut lines: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
        repository.write("notes.txt", &format!("{}\n", lines.join("\n")));
        repository.commit("base");
        lines[1] = "line 2 changed".into();
        lines[17] = "line 18 changed".into();
        repository.write("notes.txt", &format!("{}\n", lines.join("\n")));
        repository
    }

    fn hunk_batch_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        let mut lines: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
        repository.write("notes.txt", &format!("{}\n", lines.join("\n")));
        repository.commit("base");
        lines[1] = "line 2 changed".into();
        lines[14] = "line 15 changed".into();
        lines[27] = "line 28 changed".into();
        repository.write("notes.txt", &format!("{}\n", lines.join("\n")));
        repository
    }

    fn keyboard_hunk_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        let lines: Vec<String> = (1..=60).map(|line| format!("line {line}")).collect();
        repository.write("notes.txt", &format!("{}\n", lines.join("\n")));
        repository.commit("base");
        let changed = (1..=60)
            .map(|line| format!("line {line} changed"))
            .collect::<Vec<_>>();
        repository.write("notes.txt", &format!("{}\n", changed.join("\n")));
        repository
    }

    fn no_newline_boundary_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        fs::write(repository.path().join("boundary.txt"), b"first\nsecond")
            .expect("write base without a final newline");
        repository.commit("base without final newline");
        fs::write(repository.path().join("boundary.txt"), b"first\nSECOND\n")
            .expect("replace the no-newline line and add a final newline");
        repository
    }

    fn cherry_pick_conflict_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("conflict.txt", "base\n");
        repository.commit("initial commit");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("conflict.txt", "picked change\n");
        repository.commit("picked change");
        let picked_oid = repository.head_oid();
        repository.git(&["checkout", "-q", "main"]);
        repository.write("conflict.txt", "main\n");
        repository.commit("main change");
        repository.git_expect_failure(&["cherry-pick", picked_oid.as_str()]);
        repository
    }

    fn revert_conflict_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("conflict.txt", "base\n");
        repository.commit("initial commit");
        repository.write("conflict.txt", "change\n");
        repository.commit("to revert");
        let revert_target = repository.head_oid();
        repository.write("conflict.txt", "later\n");
        repository.commit("later");
        repository.git_expect_failure(&["revert", "--no-edit", revert_target.as_str()]);
        repository
    }

    fn clean_rebase_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "topic"]);
        repository.write("topic.txt", "topic work\n");
        repository.commit("topic work");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("main.txt", "main work\n");
        repository.commit("main work");
        repository.git(&["checkout", "-q", "topic"]);
        repository
    }

    fn cherry_pick_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("feature.txt", "feature work\n");
        repository.commit("feature work");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("main.txt", "main work\n");
        repository.commit("main work");
        repository
    }

    fn cherry_pick_empty_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.git(&["commit", "-q", "--allow-empty", "-m", "empty feature work"]);
        repository.git(&["checkout", "-q", "main"]);
        repository.write("main.txt", "main work\n");
        repository.commit("main work");
        repository
    }

    fn cherry_pick_range_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("a.txt", "range one\n");
        repository.commit("range one");
        repository.write("b.txt", "range two\n");
        repository.commit("range two");
        repository.write("c.txt", "range three\n");
        repository.commit("range three");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("main.txt", "main work\n");
        repository.commit("main work");
        repository
    }

    fn revert_ui_fixture() -> GitFixture {
        let repository = GitFixture::new();
        repository.write("base.txt", "base\n");
        repository.commit("base");
        repository.write("feature.txt", "feature work\n");
        repository.commit("add feature");
        repository.write("later.txt", "later work\n");
        repository.commit("later work");
        repository
    }

    fn add_app_with_registry(
        cx: &mut TestAppContext,
        initial_path: String,
        registry: Option<Registry>,
    ) -> (Entity<DesktopApp>, &mut VisualTestContext) {
        // Git runs through a real Tokio worker and OS processes, outside GPUI's
        // deterministic executor. Parking lets the test wait for those tasks.
        cx.executor().allow_parking();
        i18n::set_locale(Locale::En);
        cx.update(bind_keys);
        cx.add_window_view(move |window, cx| {
            DesktopApp::new_with_registry(window, cx, initial_path, registry)
        })
    }

    fn add_app(cx: &mut TestAppContext) -> (Entity<DesktopApp>, &mut VisualTestContext) {
        add_app_with_registry(
            cx,
            String::new(),
            Some(Registry::open_in_memory().expect("in-memory repository registry")),
        )
    }

    fn app_state<T>(
        app: &Entity<DesktopApp>,
        cx: &VisualTestContext,
        read: impl FnOnce(&DesktopApp) -> T,
    ) -> T {
        app.read_with(cx, |app, _| read(app))
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        click_with_modifiers(cx, selector, Modifiers::none());
    }

    fn click_with_modifiers(
        cx: &mut VisualTestContext,
        selector: &'static str,
        modifiers: Modifiers,
    ) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing debug selector `{selector}`"));
        cx.simulate_click(bounds.center(), modifiers);
    }

    /// Click inside the editor's top-left padding. Pointer placement now moves
    /// the caret, so a click at the center of a tall editor lands on a later
    /// line; this reaches the start of the first line for draft-entry tests.
    fn click_editor_start(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing debug selector `{selector}`"));
        cx.simulate_click(
            gpui::point(bounds.left() + px(6.), bounds.top() + px(6.)),
            Modifiers::none(),
        );
    }

    fn press_keys(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    fn accessibility_tree(cx: &mut VisualTestContext) -> serde_json::Value {
        // Test windows start without assistive technology attached; this
        // connects the test accessibility adapter so the tree is captured.
        cx.simulate_accessibility_activation();
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree JSON");
        serde_json::from_str(&json).expect("valid accessibility tree JSON")
    }

    fn accessibility_node<'a>(
        nodes: &'a serde_json::Map<String, serde_json::Value>,
        label: &str,
    ) -> &'a serde_json::Value {
        nodes
            .iter()
            .find(|(_, node)| node["aria"]["label"].as_str() == Some(label))
            .map(|(_, node)| node)
            .unwrap_or_else(|| panic!("missing accessibility node with label `{label}`"))
    }

    /// Returns the accessible name of whichever control currently owns
    /// keyboard focus. Unlabeled focus is reported as `<unlabeled>` so tests
    /// fail loudly when a tab stop has no name.
    fn focused_accessible_label(cx: &mut VisualTestContext) -> String {
        let tree = accessibility_tree(cx);
        let Some(id) = tree["gpui_focus"].as_str() else {
            return "<none>".to_owned();
        };
        tree["nodes"][id]["aria"]["label"]
            .as_str()
            .unwrap_or("<unlabeled>")
            .to_owned()
    }

    /// Presses Tab until the control with `label` has keyboard focus.
    fn tab_until(cx: &mut VisualTestContext, label: &str) {
        let mut visited = Vec::new();
        for _ in 0..250 {
            let current = focused_accessible_label(cx);
            if current == label {
                return;
            }
            visited.push(current);
            press_keys(cx, "tab");
        }
        panic!("Tab never reached `{label}`; visited {visited:?}");
    }

    /// Presses Shift+Tab until the control with `label` has keyboard focus.
    fn shift_tab_until(cx: &mut VisualTestContext, label: &str) {
        let mut visited = Vec::new();
        for _ in 0..250 {
            let current = focused_accessible_label(cx);
            if current == label {
                return;
            }
            visited.push(current);
            press_keys(cx, "shift-tab");
        }
        panic!("Shift+Tab never reached `{label}`; visited {visited:?}");
    }

    /// Dispatches a complete keyboard activation: key-down through the normal
    /// keystroke path and the matching key-up, which is when GPUI activates a
    /// focused clickable element. Text-input Enter handling only needs the
    /// key-down path used by `press_keys` and is unaffected.
    fn activate_with_key(cx: &mut VisualTestContext, key: &'static str) {
        press_keys(cx, key);
        let keystroke = gpui::Keystroke::parse(key).expect("valid activation keystroke");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    fn assert_focused_label(cx: &mut VisualTestContext, expected: &str) {
        assert_eq!(
            focused_accessible_label(cx),
            expected,
            "unexpected control has keyboard focus"
        );
    }

    fn scroll_into_view(
        cx: &mut VisualTestContext,
        selector: &'static str,
        scroller: &'static str,
    ) {
        for _ in 0..20 {
            let viewport = cx
                .debug_bounds(scroller)
                .unwrap_or_else(|| panic!("missing debug selector `{scroller}`"));
            let target = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing debug selector `{selector}`"));
            let viewport_center = viewport.center();
            let target_center = target.center();
            let top = viewport.origin.y + px(4.);
            let bottom = viewport.origin.y + viewport.size.height - px(4.);
            if target_center.y >= top && target_center.y <= bottom {
                return;
            }
            let delta_y = if target_center.y > bottom {
                -180.
            } else {
                180.
            };
            cx.simulate_event(gpui::ScrollEvent {
                position: viewport_center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta_y))),
                ..Default::default()
            });
            cx.run_until_parked();
        }
        panic!("`{selector}` did not scroll into view within `{scroller}`");
    }

    fn leaked_selector(prefix: &str, index: usize) -> &'static str {
        Box::leak(format!("{prefix}-{index}").into_boxed_str())
    }

    fn diff_line_selection(
        diff: &FileDiffView,
        kind: DiffLineKindView,
        content: &str,
    ) -> DiffLineSelection {
        for (hunk_index, hunk) in diff.hunks.iter().enumerate() {
            for (line_index, line) in hunk.lines.iter().enumerate() {
                if line.kind == kind && line.content == content {
                    return DiffLineSelection {
                        hunk_index,
                        line_index,
                    };
                }
            }
        }
        panic!("line {kind:?} with content {content:?} was not found in the diff");
    }

    fn line_selector(selection: DiffLineSelection) -> &'static str {
        Box::leak(
            format!(
                "select-line-{}-{}",
                selection.hunk_index, selection.line_index
            )
            .into_boxed_str(),
        )
    }

    fn change_line_selections(diff: &FileDiffView) -> Vec<DiffLineSelection> {
        let mut selections = Vec::new();
        for (hunk_index, hunk) in diff.hunks.iter().enumerate() {
            for (line_index, line) in hunk.lines.iter().enumerate() {
                if matches!(
                    line.kind,
                    DiffLineKindView::Addition | DiffLineKindView::Deletion
                ) {
                    selections.push(DiffLineSelection {
                        hunk_index,
                        line_index,
                    });
                }
            }
        }
        selections
    }

    fn rebase_todo_actions(
        app: &Entity<DesktopApp>,
        cx: &VisualTestContext,
    ) -> Vec<RebaseTodoAction> {
        app_state(app, cx, |app| {
            app.rebase_todo_editor
                .as_ref()
                .map(|editor| editor.rows.iter().map(|row| row.action).collect())
                .unwrap_or_default()
        })
    }

    fn rebase_todo_subjects(app: &Entity<DesktopApp>, cx: &VisualTestContext) -> Vec<String> {
        app_state(app, cx, |app| {
            app.rebase_todo_editor
                .as_ref()
                .map(|editor| editor.rows.iter().map(|row| row.subject.clone()).collect())
                .unwrap_or_default()
        })
    }

    /// Type a repository path into the GPUI editor and open it through the
    /// keybinding on Enter. Returns the opened repository snapshot.
    fn open_with_enter(
        app: &Entity<DesktopApp>,
        cx: &mut VisualTestContext,
        repository: &Path,
    ) -> RepositoryView {
        let path = repository.to_string_lossy().into_owned();
        click(cx, "repository-path-input");
        cx.simulate_input(&path);

        let typed_path = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        assert_eq!(typed_path, path, "typing must update the path model");

        cx.simulate_keystrokes("enter");
        assert_idle(app, cx);

        let (view, error, working) = app_state(app, cx, |app| {
            (app.repository.clone(), app.error.clone(), app.working)
        });
        assert!(error.is_none(), "repository open failed: {error:?}");
        assert!(!working, "open should finish before the keystroke returns");
        view.expect("Enter should open the repository")
    }

    fn assert_idle(app: &Entity<DesktopApp>, cx: &VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            // GPUI tasks awaiting a Tokio JoinHandle are woken on the worker
            // thread. Poll both executors until every real Git subprocess and
            // every follow-up read has settled.
            cx.run_until_parked();
            let busy = app_state(app, cx, |app| {
                (
                    app.working,
                    app.writing,
                    app.branches_loading,
                    app.history_loading,
                    app.diff_loading,
                    app.rebase_todo_loading,
                )
            });
            if busy == (false, false, false, false, false, false) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for GPUI/Tokio work; still busy: {busy:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn commit_hints_reflect_the_guards_enforced_by_the_application() {
        assert!(commit_hint(0, 0, false, false).contains("Stage files"));
        assert!(commit_hint(2, 0, false, false).contains("2 staged"));
        assert!(commit_hint(0, 1, false, false).contains("1 conflicted"));
        assert!(commit_hint(0, 0, true, true).contains("cannot be amended"));
        assert!(commit_hint(0, 0, true, false).contains("Rewriting"));
    }

    #[test]
    fn short_oids_are_bounded_display_strings() {
        assert_eq!(short_oid("0123456789abcdef"), "01234567");
    }

    #[test]
    fn commit_range_selection_requires_one_non_merge_first_parent_chain() {
        fn commit(oid: &str, parents: &[&str]) -> CommitSummaryView {
            CommitSummaryView {
                oid: oid.to_owned(),
                parent_oids: parents.iter().map(|parent| (*parent).to_owned()).collect(),
                author_name: "Test User".into(),
                author_email: "test@example.invalid".into(),
                authored_at: "2026-12-31T00:00:00+00:00".into(),
                subject: oid.to_owned(),
                body: String::new(),
            }
        }

        let linear = vec![
            commit("d", &["c"]),
            commit("c", &["b"]),
            commit("b", &["a"]),
            commit("a", &[]),
        ];
        assert_eq!(
            linear_commit_chain_between(&linear, "d", "b"),
            Ok(Some(vec!["b".into(), "c".into(), "d".into()]))
        );
        assert_eq!(
            linear_commit_chain_between(&linear, "b", "d"),
            Ok(Some(vec!["b".into(), "c".into(), "d".into()])),
            "endpoints can be shift-clicked in either order"
        );
        assert_eq!(
            linear_commit_chain_between(&linear, "c", "c"),
            Ok(Some(vec!["c".into()]))
        );

        let gap = vec![commit("d", &["c"]), commit("b", &["a"]), commit("a", &[])];
        assert_eq!(linear_commit_chain_between(&gap, "d", "a"), Ok(None));

        let merged = vec![
            commit("d", &["c"]),
            commit("c", &["b", "x"]),
            commit("b", &["a"]),
            commit("a", &[]),
            commit("x", &["a"]),
        ];
        assert!(
            matches!(
                linear_commit_chain_between(&merged, "d", "b"),
                Err(message) if message.contains("merge")
            ),
            "a range crossing a merge commit must be rejected"
        );
        assert!(
            matches!(
                linear_commit_chain_between(&merged, "d", "x"),
                Err(message) if message.contains("merge")
            ),
            "a side-branch endpoint across a merge is not a valid range"
        );

        let side_by_side = vec![
            commit("main", &["base"]),
            commit("side", &["base"]),
            commit("base", &[]),
        ];
        assert_eq!(
            linear_commit_chain_between(&side_by_side, "main", "side"),
            Ok(None),
            "siblings are not on one ancestor chain"
        );
    }

    #[gpui::test]
    async fn path_enter_file_diff_stage_commit_and_amend(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let initial_oid = repository.head_oid();
        let (app, cx) = add_app(cx);

        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(
            Path::new(&opened.root_path)
                .file_name()
                .and_then(|name| name.to_str()),
            repository.path().file_name().and_then(|name| name.to_str())
        );
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        assert_eq!(opened.branch.oid.as_deref(), Some(initial_oid.as_str()));
        assert_eq!(opened.files.len(), 1);
        assert_eq!(opened.files[0].path, "tracked.txt");
        assert!(opened.files[0].unstaged);
        assert!(!opened.files[0].staged);

        let branches = app_state(&app, cx, |app| app.branches.clone());
        assert!(branches.iter().any(|branch| branch.name == "main"));
        let history = app_state(&app, cx, |app| app.history.clone());
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].subject, "initial commit");
        assert_eq!(history[0].oid, initial_oid);

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let unstaged_diff = app_state(&app, cx, |app| {
            (app.diff.clone(), app.diff_staged, app.diff_error.clone())
        });
        assert!(
            unstaged_diff.2.is_none(),
            "diff error: {:?}",
            unstaged_diff.2
        );
        assert_eq!(unstaged_diff.1, Some(false));
        assert_eq!(
            app_state(&app, cx, |app| { app.selected_file.clone() }),
            Some("tracked.txt".to_owned())
        );
        let unstaged_diff = unstaged_diff.0.expect("diff snapshot");
        assert!(!unstaged_diff.staged);
        assert_eq!(unstaged_diff.added_lines, 1);
        assert_eq!(unstaged_diff.removed_lines, 1);
        assert!(
            unstaged_diff
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| line.kind == DiffLineKindView::Addition && line.content == "two")
        );

        let before_stage = app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision);
        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        let staged = app_state(&app, cx, |app| {
            (app.repository.clone(), app.diff.clone(), app.diff_staged)
        });
        let staged_view = staged.0.expect("staged view");
        assert!(staged_view.revision > before_stage);
        assert!(staged_view.files[0].staged);
        assert!(!staged_view.files[0].unstaged);
        assert_eq!(staged.2, Some(true));
        let staged_diff = staged.1.expect("staged diff reload");
        assert!(staged_diff.staged);
        assert!(
            staged_diff
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| line.kind == DiffLineKindView::Addition && line.content == "two")
        );

        click(cx, "unstage-button-0");
        assert_idle(&app, cx);
        let unstaged = app_state(&app, cx, |app| app.repository.clone()).expect("unstaged view");
        assert!(unstaged.revision > staged_view.revision);
        assert!(unstaged.files[0].unstaged);
        assert!(!unstaged.files[0].staged);

        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        click(cx, "commit-message-input");
        cx.simulate_input("Add tracked file");
        // Git treats the first paragraph as the subject; a blank line starts
        // the body. The GPUI editor inserts newlines through its Enter action.
        cx.simulate_keystrokes("enter enter");
        cx.simulate_input("body line");
        let message = app.read_with(cx, |app, cx| app.message_value.read(cx).clone());
        assert_eq!(message, "Add tracked file\n\nbody line");

        click(cx, "commit-button");
        assert_idle(&app, cx);
        let committed = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
                app.message_value.clone(),
            )
        });
        assert!(committed.0.is_none(), "commit failed: {:?}", committed.0);
        assert!(committed.1.expect("view after commit").files.is_empty());
        assert_eq!(committed.2.len(), 2);
        assert_eq!(committed.2[0].subject, "Add tracked file");
        assert!(committed.2[0].body.contains("body line"));
        let message_after_commit = app.read_with(cx, |app, cx| app.message_value.read(cx).clone());
        assert_eq!(message_after_commit, "");
        assert!(!app_state(&app, cx, |app| app.amend));
        let first_commit_oid = repository.head_oid();
        assert_ne!(first_commit_oid, initial_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "2");

        repository.write("tracked.txt", "three\n");
        let before_refresh = app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision);
        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let refreshed = app_state(&app, cx, |app| app.repository.clone()).expect("refreshed view");
        assert!(refreshed.revision > before_refresh);
        assert_eq!(refreshed.files.len(), 1);
        assert!(refreshed.files[0].unstaged);

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        click(cx, "commit-message-input");
        cx.simulate_input("Amend the tracked file");
        click(cx, "amend-toggle");
        assert!(app_state(&app, cx, |app| app.amend));
        click(cx, "commit-button");
        assert_idle(&app, cx);

        let amended = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(amended.0.is_none(), "amend failed: {:?}", amended.0);
        assert!(amended.1.expect("view after amend").files.is_empty());
        assert_eq!(amended.2.len(), 2, "amend must replace, not add, a commit");
        assert_eq!(amended.2[0].subject, "Amend the tracked file");
        let amended_oid = repository.head_oid();
        assert_ne!(amended_oid, first_commit_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "2");
        assert!(!app_state(&app, cx, |app| app.amend));
    }

    #[gpui::test]
    async fn branch_selection_and_staged_unstaged_diff_modes(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("history.txt", "main\n");
        repository.commit("main commit");
        repository.git(&["checkout", "-q", "-b", "feature"]);
        repository.write("feature.txt", "feature\n");
        repository.commit("feature commit");
        repository.git(&["checkout", "-q", "main"]);
        repository.write("both.txt", "base\n");
        repository.commit("add both");
        repository.write("both.txt", "staged\n");
        repository.git(&["add", "both.txt"]);
        repository.write("both.txt", "unstaged\n");

        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        assert_eq!(opened.files.len(), 1);
        assert!(opened.files[0].staged && opened.files[0].unstaged);
        assert!(
            app_state(&app, cx, |app| app
                .history
                .first()
                .map(|commit| commit.subject.clone()))
            .as_deref()
                == Some("add both")
        );

        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature")
            .expect("feature branch in list");
        let feature_name = branches[feature_index].full_name.clone();
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        assert_eq!(
            app_state(&app, cx, |app| app.selected_branch.clone()),
            Some(feature_name)
        );
        assert_eq!(
            app_state(&app, cx, |app| app
                .history
                .first()
                .map(|commit| commit.subject.clone())),
            Some("feature commit".to_owned())
        );

        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        assert_eq!(
            app_state(&app, cx, |app| app
                .history
                .first()
                .map(|commit| commit.subject.clone())),
            Some("add both".to_owned())
        );

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let unstaged = app_state(&app, cx, |app| {
            (app.diff.clone(), app.diff_staged, app.diff_error.clone())
        });
        assert!(unstaged.2.is_none(), "diff error: {:?}", unstaged.2);
        assert_eq!(unstaged.1, Some(false));
        let unstaged = unstaged.0.expect("unstaged side diff");
        assert!(!unstaged.staged);
        assert!(
            unstaged
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| line.kind == DiffLineKindView::Addition && line.content == "unstaged")
        );

        click(cx, "diff-mode-staged");
        assert_idle(&app, cx);
        let staged = app_state(&app, cx, |app| {
            (app.diff.clone(), app.diff_staged, app.diff_error.clone())
        });
        assert!(staged.2.is_none(), "diff error: {:?}", staged.2);
        assert_eq!(staged.1, Some(true));
        let staged = staged.0.expect("staged side diff");
        assert!(staged.staged);
        assert!(
            staged
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| line.kind == DiffLineKindView::Addition && line.content == "staged")
        );
        assert!(
            !staged
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| line.content == "unstaged"),
            "the staged diff must not render worktree-only content"
        );

        click(cx, "diff-mode-unstaged");
        assert_idle(&app, cx);
        assert_eq!(app_state(&app, cx, |app| app.diff_staged), Some(false));
        assert!(
            app_state(&app, cx, |app| app.diff.clone())
                .expect("unstaged side restored")
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .any(|line| {
                    line.kind == DiffLineKindView::Addition && line.content == "unstaged"
                })
        );
    }

    #[gpui::test]
    async fn path_editor_backspace_paste_and_enter(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let path = repository.path().to_string_lossy().into_owned();
        let (app, cx) = add_app(cx);

        click(cx, "repository-path-input");
        cx.simulate_input("junk");
        assert_eq!(
            app.read_with(cx, |app, cx| app.path_value.read(cx).clone()),
            "junk"
        );

        // Backspace is dispatched as a GPUI action through the shared key
        // binding installed by `bind_text_keys`.
        cx.simulate_keystrokes("backspace backspace backspace backspace");
        assert_eq!(
            app.read_with(cx, |app, cx| app.path_value.read(cx).clone()),
            ""
        );

        cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(
            app.read_with(cx, |app, cx| app.path_value.read(cx).clone()),
            path,
            "Ctrl+V must paste through the GPUI clipboard bridge"
        );

        cx.simulate_keystrokes("enter");
        assert_idle(&app, cx);
        let (view, error) = app_state(&app, cx, |app| (app.repository.clone(), app.error.clone()));
        assert!(error.is_none(), "pasted repository path failed: {error:?}");
        assert!(
            view.is_some(),
            "Enter should open the pasted repository path"
        );
    }

    #[gpui::test]
    async fn focus_switch_between_editors_keeps_values_independent(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let path_text = repository.path().to_string_lossy().into_owned();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);

        click(cx, "branch-name-input");
        cx.simulate_input("focus-branch");
        click(cx, "commit-message-input");
        cx.simulate_input("focus message");
        let first = app.read_with(cx, |app, cx| {
            (
                app.path_value.read(cx).clone(),
                app.branch_name_value.read(cx).clone(),
                app.message_value.read(cx).clone(),
            )
        });
        assert_eq!(first.0, path_text);
        assert_eq!(first.1, "focus-branch");
        assert_eq!(first.2, "focus message");

        // Switching focus back must direct Backspace and Enter to the newly
        // focused editor only. The other editors keep their existing values.
        click(cx, "branch-name-input");
        cx.simulate_keystrokes("backspace");
        let after_backspace = app.read_with(cx, |app, cx| {
            (
                app.branch_name_value.read(cx).clone(),
                app.message_value.read(cx).clone(),
            )
        });
        assert_eq!(after_backspace.0, "focus-branc");
        assert_eq!(after_backspace.1, "focus message");

        click(cx, "commit-message-input");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("second line");
        click(cx, "repository-path-input");
        cx.simulate_input("x");
        let final_state = app.read_with(cx, |app, cx| {
            (
                app.path_value.read(cx).clone(),
                app.branch_name_value.read(cx).clone(),
                app.message_value.read(cx).clone(),
            )
        });
        assert_eq!(final_state.0, format!("{path_text}x"));
        assert_eq!(final_state.1, "focus-branc");
        assert_eq!(final_state.2, "focus message\nsecond line");
    }

    #[gpui::test]
    async fn clipboard_paste_multiline_commit_message_and_commit(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let initial_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        click(cx, "commit-message-input");
        cx.write_to_clipboard(ClipboardItem::new_string(
            "Subject from clipboard\r\n\r\nBody first\r\nBody second".to_owned(),
        ));
        cx.simulate_keystrokes("ctrl-v");

        let pasted = app.read_with(cx, |app, cx| {
            (
                app.message_value.read(cx).clone(),
                app.error.clone(),
                app.working,
            )
        });
        assert_eq!(
            pasted.0, "Subject from clipboard\n\nBody first\nBody second",
            "the multiline editor must normalize CRLF pasted through the clipboard"
        );
        assert!(pasted.1.is_none());
        assert!(!pasted.2);

        click(cx, "commit-button");
        assert_idle(&app, cx);
        let committed = app.read_with(cx, |app, cx| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
                app.message_value.read(cx).clone(),
            )
        });
        assert!(committed.0.is_none(), "commit failed: {:?}", committed.0);
        assert!(committed.1.expect("view after commit").files.is_empty());
        assert_eq!(committed.2.len(), 2);
        assert_eq!(committed.2[0].subject, "Subject from clipboard");
        assert!(committed.2[0].body.contains("Body first"));
        assert!(committed.2[0].body.contains("Body second"));
        assert_eq!(committed.3, "");
        assert_ne!(repository.head_oid(), initial_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "2");
    }

    #[gpui::test]
    async fn discard_requires_confirmation_and_preserves_staged_content(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("tracked.txt", "base\n");
        repository.commit("initial commit");
        repository.write("tracked.txt", "staged\n");
        repository.git(&["add", "tracked.txt"]);
        repository.write("tracked.txt", "worktree\n");
        repository.write("scratch.txt", "temporary\n");
        let initial_oid = repository.head_oid();

        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let revision = opened.revision;
        let tracked_index = opened
            .files
            .iter()
            .position(|file| file.path == "tracked.txt")
            .expect("tracked file in view");
        let tracked = &opened.files[tracked_index];
        assert!(tracked.staged && tracked.unstaged);
        assert!(opened.files.iter().any(|file| {
            file.path == "scratch.txt" && file.kind == FileChangeKindView::Untracked
        }));
        let tracked_discard = leaked_selector("discard-button", tracked_index);

        // The first click only opens a confirmation and never touches disk.
        click(cx, tracked_discard);
        assert_eq!(
            app_state(&app, cx, |app| app.pending_discard.clone()),
            Some("tracked.txt".to_owned())
        );
        assert!(
            cx.debug_bounds("discard-confirmation").is_some(),
            "the confirmation strip must be rendered"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree file"),
            "worktree\n"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision),
            revision,
            "opening a confirmation is not a repository write"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.error.clone().map(|error| error.code)),
            None
        );

        click(cx, "cancel-discard");
        assert_eq!(app_state(&app, cx, |app| app.pending_discard.clone()), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree file"),
            "worktree\n"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision),
            revision
        );

        click(cx, tracked_discard);
        click(cx, "confirm-discard");
        assert_idle(&app, cx);
        let state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_discard.clone(),
            )
        });
        assert!(state.0.is_none(), "discard failed: {:?}", state.0);
        assert_eq!(state.2, None);
        let view = state.1.expect("view after discard");
        assert!(view.revision > revision);
        let tracked = view
            .files
            .iter()
            .find(|file| file.path == "tracked.txt")
            .expect("tracked file still present");
        assert!(tracked.staged);
        assert!(!tracked.unstaged);
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt"))
                .expect("read restored worktree file"),
            "staged\n",
            "discard restores the worktree from the index and keeps staged content"
        );
        assert_eq!(
            repository.git(&["show", ":tracked.txt"]),
            "staged",
            "the staged index must not be modified"
        );
        assert_eq!(repository.head_oid(), initial_oid);

        let tracked_index = view
            .files
            .iter()
            .position(|file| file.path == "tracked.txt")
            .expect("tracked file index");
        assert_eq!(
            cx.debug_bounds(leaked_selector("discard-button", tracked_index)),
            None,
            "a staged-only file must not offer a discard button"
        );

        let scratch_index = view
            .files
            .iter()
            .position(|file| file.path == "scratch.txt")
            .expect("untracked file index");
        let revision_before_untracked_discard = view.revision;
        click(cx, leaked_selector("discard-button", scratch_index));
        assert_eq!(
            app_state(&app, cx, |app| app.pending_discard.clone()),
            Some("scratch.txt".to_owned())
        );
        click(cx, "confirm-discard");
        assert_idle(&app, cx);
        let state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_discard.clone(),
            )
        });
        assert!(state.0.is_none(), "untracked discard failed: {:?}", state.0);
        assert_eq!(state.2, None);
        assert!(!repository.path().join("scratch.txt").exists());
        let view = state.1.expect("view after deleting the untracked file");
        assert!(view.revision > revision_before_untracked_discard);
        assert_eq!(view.files.len(), 1);
        assert!(view.files[0].staged && !view.files[0].unstaged);
        assert_eq!(repository.head_oid(), initial_oid);
    }

    #[gpui::test]
    async fn disabled_commit_and_empty_message_do_not_write_git(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let initial_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let revision = opened.revision;

        click(cx, "commit-message-input");
        cx.simulate_input("No staged changes");
        // There are no staged files, so Commit is visually disabled. Clicking
        // its rectangle must still be a no-op at the handler boundary.
        click(cx, "commit-button");
        let disabled_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.as_ref().unwrap().revision,
                app.history.len(),
                app.working,
                app.writing,
            )
        });
        assert_eq!(disabled_state.0.map(|error| error.code), None);
        assert_eq!(disabled_state.1, revision);
        assert_eq!(disabled_state.2, 1);
        assert!(!disabled_state.3 && !disabled_state.4);
        assert_eq!(repository.head_oid(), initial_oid);

        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        let revision_after_stage =
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision);
        assert!(revision_after_stage > revision);

        // Clear the existing text with the keyboard, then submit only spaces.
        click(cx, "commit-message-input");
        cx.simulate_keystrokes(&"backspace ".repeat("No staged changes".len()));
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            ""
        );
        cx.simulate_input("   ");
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            "   "
        );
        click(cx, "commit-button");
        let empty_message_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.as_ref().unwrap().revision,
                app.history.len(),
                app.working,
            )
        });
        assert_eq!(
            empty_message_state.0.map(|error| error.code),
            Some("invalid_input".to_owned())
        );
        assert_eq!(
            empty_message_state.1, revision_after_stage,
            "local validation must not publish a new snapshot"
        );
        assert_eq!(empty_message_state.2, 1);
        assert!(!empty_message_state.3);
        assert_eq!(repository.head_oid(), initial_oid);
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "tracked.txt"]),
            "M  tracked.txt"
        );
    }

    #[gpui::test]
    async fn branch_create_switch_and_delete_via_gpui(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("tracked.txt", "one\n");
        repository.commit("initial commit");
        let initial_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let revision = opened.revision;

        click(cx, "branch-name-input");
        cx.simulate_input("feature/gpui-branch");
        assert_eq!(
            app.read_with(cx, |app, cx| app.branch_name_value.read(cx).clone()),
            "feature/gpui-branch"
        );
        cx.simulate_keystrokes("enter");
        assert_idle(&app, cx);

        let created_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.branch_name_value.clone(),
                app.selected_branch.clone(),
                app.history.clone(),
            )
        });
        assert!(
            created_state.0.is_none(),
            "branch creation failed: {:?}",
            created_state.0
        );
        let created = created_state.1.expect("repository after branch creation");
        assert_eq!(created.branch.head.as_deref(), Some("feature/gpui-branch"));
        assert!(created.revision > revision);
        assert_eq!(
            app.read_with(cx, |app, cx| app.branch_name_value.read(cx).clone()),
            "",
            "a successful branch creation clears its input"
        );
        assert_eq!(created_state.3, None);
        assert_eq!(created_state.4.len(), 1);
        assert_eq!(
            repository.git(&["branch", "--show-current"]),
            "feature/gpui-branch"
        );
        let branches = app_state(&app, cx, |app| app.branches.clone());
        assert!(
            branches
                .iter()
                .any(|branch| { branch.name == "feature/gpui-branch" && branch.is_head })
        );

        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        assert_eq!(
            app_state(&app, cx, |app| app.selected_branch.clone()),
            Some("refs/heads/main".to_owned())
        );
        click(cx, "checkout-branch");
        assert_idle(&app, cx);
        let switched_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_branch.clone(),
            )
        });
        assert!(
            switched_state.0.is_none(),
            "checkout failed: {:?}",
            switched_state.0
        );
        let switched = switched_state.1.expect("repository after branch switch");
        assert_eq!(switched.branch.head.as_deref(), Some("main"));
        assert!(switched.revision > created.revision);
        assert_eq!(switched_state.2, None);
        assert_eq!(repository.git(&["branch", "--show-current"]), "main");
        assert_eq!(
            repository.git(&["rev-parse", "HEAD"]),
            initial_oid,
            "switching to a branch at the same commit keeps HEAD content"
        );

        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/gpui-branch")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        assert_eq!(
            app_state(&app, cx, |app| app.selected_branch.clone()),
            Some("refs/heads/feature/gpui-branch".to_owned())
        );
        click(cx, "delete-branch");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_delete_branch.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(pending.0, Some("refs/heads/feature/gpui-branch".to_owned()));
        assert_eq!(pending.1, switched.revision);
        assert!(
            cx.debug_bounds("branch-delete-confirmation").is_some(),
            "the branch delete confirmation must be rendered"
        );
        assert_eq!(
            repository.git(&["branch", "--list", "feature/gpui-branch"]),
            "feature/gpui-branch",
            "the first click must not delete the branch"
        );

        click(cx, "cancel-delete-branch");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_delete_branch.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, switched.revision);
        assert_eq!(
            repository.git(&["branch", "--list", "feature/gpui-branch"]),
            "feature/gpui-branch"
        );

        click(cx, "delete-branch");
        click(cx, "confirm-delete-branch");
        assert_idle(&app, cx);
        let deleted_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_branch.clone(),
                app.pending_delete_branch.clone(),
                app.branches.clone(),
            )
        });
        assert!(
            deleted_state.0.is_none(),
            "branch deletion failed: {:?}",
            deleted_state.0
        );
        let deleted = deleted_state.1.expect("repository after branch deletion");
        assert_eq!(deleted.branch.head.as_deref(), Some("main"));
        assert!(deleted.revision > switched.revision);
        assert_eq!(deleted_state.2, None);
        assert_eq!(deleted_state.3, None);
        assert!(
            !deleted_state
                .4
                .iter()
                .any(|branch| branch.name == "feature/gpui-branch")
        );
        assert_eq!(
            repository.git(&["branch", "--list", "feature/gpui-branch"]),
            ""
        );
        assert_eq!(repository.git(&["branch", "--show-current"]), "main");
    }

    #[gpui::test]
    async fn merge_conflict_resolve_and_continue_via_gpui(cx: &mut TestAppContext) {
        let repository = conflicted_merge_fixture();
        let main_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.operation, None);

        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);

        let failed_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_discard.clone(),
            )
        });
        let error = failed_state
            .0
            .expect("a conflicting merge must report the Git failure");
        assert_eq!(error.code, "git_command_failed");
        let conflicted = failed_state
            .1
            .expect("repository stays visible after the conflicting merge");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        assert_eq!(conflicted.branch.head.as_deref(), Some("main"));
        assert!(
            conflicted
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert_eq!(repository.head_oid(), main_oid);
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("continue-merge-button").is_some());
        assert!(cx.debug_bounds("resolve-button-0").is_some());
        let conflicted_revision = conflicted.revision;

        // Continue is visually disabled while conflicts remain and the click
        // must be a no-op, not a second Git command.
        click(cx, "continue-merge-button");
        let unchanged = app_state(&app, cx, |app| {
            (
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
                app.error.as_ref().map(|error| error.code.clone()),
            )
        });
        assert_eq!(unchanged.0, conflicted_revision);
        assert_eq!(unchanged.1, Some(RepositoryOperationView::Merge));
        assert_eq!(unchanged.2, Some("git_command_failed".to_owned()));
        assert_eq!(repository.head_oid(), main_oid);

        // Edit the working tree outside the app, then explicitly mark the file
        // resolved. This stages it but must not commit the merge yet.
        repository.write("conflict.txt", "resolved\n");
        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_file.clone(),
            )
        });
        assert!(
            resolved_state.0.is_none(),
            "mark resolved failed: {:?}",
            resolved_state.0
        );
        let resolved = resolved_state.1.expect("repository after marking resolved");
        assert_eq!(resolved.operation, Some(RepositoryOperationView::Merge));
        assert_eq!(resolved.branch.head.as_deref(), Some("main"));
        assert!(resolved.files.iter().all(|file| !file.conflicted));
        assert!(
            resolved
                .files
                .iter()
                .any(|file| { file.path == "conflict.txt" && file.staged })
        );
        assert!(resolved.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), main_oid);
        assert!(cx.debug_bounds("continue-merge-button").is_some());

        click(cx, "continue-merge-button");
        assert_idle(&app, cx);
        let merged_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(
            merged_state.0.is_none(),
            "continue merge failed: {:?}",
            merged_state.0
        );
        let merged = merged_state.1.expect("repository after continuing merge");
        assert_eq!(merged.operation, None);
        assert!(merged.files.is_empty());
        assert_eq!(merged.branch.head.as_deref(), Some("main"));
        assert!(merged.revision > resolved.revision);
        assert_eq!(
            merged_state.2[0].parent_oids.len(),
            2,
            "continue must produce a merge commit"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt")).expect("read merged file"),
            "resolved\n"
        );
        assert_ne!(repository.head_oid(), main_oid);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn conflict_details_show_stages_and_marker_warning_via_gpui(cx: &mut TestAppContext) {
        let repository = conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "conflict.txt" && file.conflicted)
            .expect("conflicted file in view");

        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);
        let details_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.diff.clone(),
                app.conflict.clone(),
                app.diff_error.clone(),
                app.selected_file.clone(),
            )
        });
        assert_eq!(
            details_state.0.as_ref().map(|error| error.code.clone()),
            Some("git_command_failed".to_owned()),
            "the failed merge error remains until the user refreshes; opening the conflict details must not clear it"
        );
        assert!(
            details_state.1.is_none(),
            "conflicted files must use the conflict view, not a unified diff"
        );
        assert!(details_state.3.is_none(), "{:?}", details_state.3);
        assert_eq!(
            details_state.4,
            Some("conflict.txt".to_owned()),
            "selection must stay on the conflicted file"
        );
        let details = details_state.2.expect("conflict details snapshot");
        assert_eq!(details.path, "conflict.txt");
        assert_eq!(
            details
                .stages
                .iter()
                .map(|stage| stage.stage)
                .collect::<Vec<_>>(),
            vec![
                ConflictStageViewKind::Base,
                ConflictStageViewKind::Ours,
                ConflictStageViewKind::Theirs
            ]
        );
        assert_eq!(details.stages[0].text.as_deref(), Some("base\n"));
        assert_eq!(details.stages[1].text.as_deref(), Some("main\n"));
        assert_eq!(details.stages[2].text.as_deref(), Some("feature\n"));
        assert!(details.worktree_present);
        assert!(
            details.worktree_has_conflict_markers,
            "the conflict view must warn that the worktree still has markers"
        );
        assert!(cx.debug_bounds("conflict-details").is_some());
        assert!(cx.debug_bounds("conflict-stage-base").is_some());
        assert!(cx.debug_bounds("conflict-stage-ours").is_some());
        assert!(cx.debug_bounds("conflict-stage-theirs").is_some());
        assert!(cx.debug_bounds("diff-scroll").is_none());

        // Edit the working tree outside the app. A refresh reloads the same
        // selected conflict file and clears the advisory marker warning.
        repository.write("conflict.txt", "resolved\n");
        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let refreshed_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
            )
        });
        assert!(refreshed_state.0.is_none());
        let refreshed_view = refreshed_state.1.expect("repository after refresh");
        assert_eq!(
            refreshed_view.operation,
            Some(RepositoryOperationView::Merge)
        );
        assert!(
            refreshed_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted),
            "editing alone must not resolve the conflict; Mark resolved is still required"
        );
        let refreshed_details = refreshed_state.2.expect("refreshed conflict details");
        assert!(refreshed_details.worktree_present);
        assert!(
            !refreshed_details.worktree_has_conflict_markers,
            "the refreshed hint should no longer see markers"
        );
        assert_eq!(refreshed_details.stages, details.stages);
        assert!(cx.debug_bounds("conflict-details").is_some());

        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(resolved_state.0.is_none());
        let resolved_view = resolved_state.1.expect("repository after Mark resolved");
        assert_eq!(
            resolved_view.operation,
            Some(RepositoryOperationView::Merge),
            "Mark resolved stages the content without completing the merge"
        );
        assert!(resolved_view.files.iter().all(|file| !file.conflicted));
        assert!(
            resolved_state.2.is_none(),
            "the conflict panel must disappear after the file is marked resolved"
        );
        assert!(
            resolved_state.3.is_some(),
            "the regular staged diff should load for the now-resolved file"
        );
        assert_eq!(resolved_state.4, Some(true));
        assert!(cx.debug_bounds("conflict-details").is_none());
        assert!(cx.debug_bounds("continue-merge-button").is_some());
    }

    #[gpui::test]
    async fn merge_abort_requires_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = conflicted_merge_fixture();
        let main_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        let conflicted_revision = conflicted.revision;

        click(cx, "abort-merge-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationControl::Abort(
                RepositoryOperationView::Merge
            ))
        );
        assert_eq!(pending.1, conflicted_revision);
        assert_eq!(pending.2, Some(RepositoryOperationView::Merge));
        assert!(cx.debug_bounds("confirm-abort-merge").is_some());

        click(cx, "cancel-abort-merge");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, conflicted_revision);
        assert_eq!(cancelled.2, Some(RepositoryOperationView::Merge));
        assert!(cx.debug_bounds("abort-merge-button").is_some());
        assert_eq!(repository.head_oid(), main_oid);

        click(cx, "abort-merge-button");
        click(cx, "confirm-abort-merge");
        assert_idle(&app, cx);
        let aborted_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_operation_control,
            )
        });
        assert!(
            aborted_state.0.is_none(),
            "abort merge failed: {:?}",
            aborted_state.0
        );
        assert_eq!(aborted_state.2, None);
        let aborted = aborted_state.1.expect("repository after aborting merge");
        assert_eq!(aborted.operation, None);
        assert!(aborted.files.is_empty());
        assert_eq!(aborted.branch.head.as_deref(), Some("main"));
        assert!(aborted.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), main_oid);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt")).expect("read restored file"),
            "main\n"
        );
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn rebase_conflict_resolve_and_continue_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_conflict_fixture();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let original_feature_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
        assert!(
            opened
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        let conflicted_revision = opened.revision;
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        assert!(cx.debug_bounds("abort-rebase-button").is_some());
        assert_eq!(repository.head_oid(), main_oid);

        // Continue is visually disabled while conflicts remain and must not
        // invoke Git or refresh the revision.
        click(cx, "continue-rebase-button");
        let unchanged = app_state(&app, cx, |app| {
            (
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
                app.error.clone(),
            )
        });
        assert_eq!(unchanged.0, conflicted_revision);
        assert_eq!(unchanged.1, Some(RepositoryOperationView::Rebase));
        assert!(unchanged.2.is_none());

        repository.write("conflict.txt", "resolved first\n");
        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let first_resolved_state =
            app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            first_resolved_state.0.is_none(),
            "mark resolved failed: {:?}",
            first_resolved_state.0
        );
        let first_resolved = first_resolved_state
            .1
            .expect("repository after marking the first rebase conflict resolved");
        assert_eq!(
            first_resolved.operation,
            Some(RepositoryOperationView::Rebase)
        );
        assert!(first_resolved.files.iter().all(|file| !file.conflicted));
        assert!(
            first_resolved
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.staged)
        );
        assert!(first_resolved.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), main_oid);

        // The normal commit button is still rendered but must be a no-op while
        // a rebase owns the commit flow.
        click(cx, "commit-button");
        let after_commit_click = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.as_ref().unwrap().revision,
                app.working,
            )
        });
        assert!(after_commit_click.0.is_none());
        assert_eq!(after_commit_click.1, first_resolved.revision);
        assert!(!after_commit_click.2);
        assert_eq!(repository.head_oid(), main_oid);

        // The first Continue commits the first resolved feature commit and
        // advances to the next conflict in the same rebase.
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let next_state = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        let next_error = next_state
            .0
            .expect("the second rebase commit should report another conflict");
        assert_eq!(next_error.code, "git_command_failed");
        let second_conflict = next_state
            .1
            .expect("repository after the next rebase conflict");
        assert_eq!(
            second_conflict.operation,
            Some(RepositoryOperationView::Rebase)
        );
        assert!(
            second_conflict
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert!(second_conflict.revision > first_resolved.revision);
        assert_ne!(repository.head_oid(), main_oid);
        assert!(cx.debug_bounds("resolve-button-0").is_some());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());

        repository.write("conflict.txt", "resolved second\n");
        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let second_resolved_state =
            app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            second_resolved_state.0.is_none(),
            "second mark resolved failed: {:?}",
            second_resolved_state.0
        );
        let second_resolved = second_resolved_state
            .1
            .expect("repository after marking the second rebase conflict resolved");
        assert_eq!(
            second_resolved.operation,
            Some(RepositoryOperationView::Rebase)
        );
        assert!(second_resolved.files.iter().all(|file| !file.conflicted));

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let finished_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(
            finished_state.0.is_none(),
            "finishing the rebase failed: {:?}",
            finished_state.0
        );
        let finished = finished_state.1.expect("repository after the rebase");
        assert_eq!(finished.operation, None);
        assert!(finished.files.is_empty());
        assert_eq!(finished.branch.head.as_deref(), Some("feature"));
        assert!(!finished.branch.detached);
        assert!(finished.revision > second_resolved.revision);
        assert_eq!(finished_state.2[0].subject, "feature two");
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read the rebased file"),
            "resolved second\n"
        );
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(repository.git(&["rev-parse", "HEAD~2"]), main_oid);
        assert_ne!(
            repository.git(&["rev-parse", "refs/heads/feature"]),
            original_feature_oid
        );
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn cherry_pick_conflict_resolve_and_continue_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_conflict_fixture();
        let main_oid = repository.head_oid();
        let feature_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.operation, Some(RepositoryOperationView::CherryPick));
        assert!(
            opened
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        let conflicted_revision = opened.revision;
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("continue-cherry-pick-button").is_some());
        assert!(cx.debug_bounds("abort-cherry-pick-button").is_some());
        assert_eq!(repository.head_oid(), main_oid);

        repository.write("conflict.txt", "resolved pick\n");
        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved_state = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            resolved_state.0.is_none(),
            "mark resolved failed: {:?}",
            resolved_state.0
        );
        let resolved = resolved_state.1.expect("repository after resolution");
        assert_eq!(
            resolved.operation,
            Some(RepositoryOperationView::CherryPick)
        );
        assert!(resolved.files.iter().all(|file| !file.conflicted));
        assert!(resolved.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), main_oid);

        click(cx, "continue-cherry-pick-button");
        assert_idle(&app, cx);
        let completed_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(
            completed_state.0.is_none(),
            "continue cherry-pick failed: {:?}",
            completed_state.0
        );
        let completed = completed_state.1.expect("repository after cherry-pick");
        assert_eq!(completed.operation, None);
        assert!(completed.files.is_empty());
        assert_eq!(completed.branch.head.as_deref(), Some("main"));
        assert!(completed.revision > resolved.revision);
        assert_eq!(completed_state.2[0].subject, "picked change");
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read the cherry-picked file"),
            "resolved pick\n"
        );
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), main_oid);
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/feature"]),
            feature_oid
        );
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn revert_conflict_resolve_and_continue_via_gpui(cx: &mut TestAppContext) {
        let repository = revert_conflict_fixture();
        let head_before = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.operation, Some(RepositoryOperationView::Revert));
        assert!(
            opened
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        let conflicted_revision = opened.revision;
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("continue-revert-button").is_some());
        assert!(cx.debug_bounds("abort-revert-button").is_some());
        assert_eq!(repository.head_oid(), head_before);

        repository.write("conflict.txt", "resolved revert\n");
        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved_state = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            resolved_state.0.is_none(),
            "mark resolved failed: {:?}",
            resolved_state.0
        );
        let resolved = resolved_state.1.expect("repository after resolution");
        assert_eq!(resolved.operation, Some(RepositoryOperationView::Revert));
        assert!(resolved.files.iter().all(|file| !file.conflicted));
        assert!(resolved.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), head_before);

        click(cx, "continue-revert-button");
        assert_idle(&app, cx);
        let completed_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(
            completed_state.0.is_none(),
            "continue revert failed: {:?}",
            completed_state.0
        );
        let completed = completed_state.1.expect("repository after revert");
        assert_eq!(completed.operation, None);
        assert!(completed.files.is_empty());
        assert_eq!(completed.branch.head.as_deref(), Some("main"));
        assert!(completed.revision > resolved.revision);
        assert_eq!(completed_state.2[0].subject, "Revert \"to revert\"");
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read the reverted file"),
            "resolved revert\n"
        );
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), head_before);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn rebase_abort_requires_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_conflict_fixture();
        let original_feature_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Rebase));
        let conflicted_revision = conflicted.revision;
        let head_at_conflict = repository.head_oid();

        click(cx, "abort-rebase-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationControl::Abort(
                RepositoryOperationView::Rebase
            ))
        );
        assert_eq!(pending.1, conflicted_revision);
        assert_eq!(pending.2, Some(RepositoryOperationView::Rebase));
        assert!(cx.debug_bounds("confirm-abort-rebase").is_some());

        click(cx, "cancel-abort-rebase");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, conflicted_revision);
        assert_eq!(cancelled.2, Some(RepositoryOperationView::Rebase));
        assert!(cx.debug_bounds("abort-rebase-button").is_some());
        assert_eq!(repository.head_oid(), head_at_conflict);

        click(cx, "abort-rebase-button");
        click(cx, "confirm-abort-rebase");
        assert_idle(&app, cx);
        let aborted_state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_operation_control,
            )
        });
        assert!(
            aborted_state.0.is_none(),
            "abort rebase failed: {:?}",
            aborted_state.0
        );
        assert_eq!(aborted_state.2, None);
        let aborted = aborted_state.1.expect("repository after aborting rebase");
        assert_eq!(aborted.operation, None);
        assert!(aborted.files.is_empty());
        assert_eq!(aborted.branch.head.as_deref(), Some("feature"));
        assert!(!aborted.branch.detached);
        assert!(aborted.revision > conflicted_revision);
        assert_eq!(repository.head_oid(), original_feature_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read the restored feature file"),
            "feature two\n"
        );
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn rebase_start_requires_confirmation_and_completes_via_gpui(cx: &mut TestAppContext) {
        let repository = clean_rebase_ui_fixture();
        let initial_head = repository.head_oid();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("topic"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        let main_full_name = branches[main_index].full_name.clone();
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        let selected = app_state(&app, cx, |app| {
            (
                app.selected_branch.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(selected.0, Some(main_full_name.clone()));
        assert_eq!(selected.1, opened.revision);
        assert!(cx.debug_bounds("rebase-branch-action").is_some());
        assert!(cx.debug_bounds("rebase-branch-button").is_some());

        click(cx, "rebase-branch-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationStart::Rebase {
                branch_full_name: main_full_name.clone(),
                empty_mode: RebaseEmptyMode::Drop,
            })
        );
        assert_eq!(pending.1, opened.revision);
        assert!(cx.debug_bounds("start-operation-confirmation").is_some());
        assert!(cx.debug_bounds("confirm-start-operation").is_some());
        assert!(cx.debug_bounds("cancel-start-operation").is_some());
        assert_eq!(
            repository.head_oid(),
            initial_head,
            "requesting confirmation must not run Git"
        );

        click(cx, "cancel-start-operation");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, opened.revision);
        assert_eq!(repository.head_oid(), initial_head);
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert!(cx.debug_bounds("rebase-branch-button").is_some());

        click(cx, "rebase-branch-button");
        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let finished = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_branch.clone(),
                app.pending_operation_start.clone(),
                app.history.clone(),
            )
        });
        assert!(
            finished.0.is_none(),
            "rebase start failed: {:?}",
            finished.0
        );
        assert_eq!(finished.3, None);
        let view = finished.1.expect("repository after rebase start");
        assert_eq!(view.operation, None);
        assert!(view.files.is_empty());
        assert_eq!(view.branch.head.as_deref(), Some("topic"));
        assert!(!view.branch.detached);
        assert!(view.revision > opened.revision);
        assert_eq!(finished.2, None);
        assert_eq!(finished.4[0].subject, "topic work");
        assert_eq!(finished.4[0].parent_oids, vec![main_oid.clone()]);
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), main_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "3");
        assert_eq!(repository.git(&["branch", "--show-current"]), "topic");
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn cherry_pick_selected_commit_requires_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_ui_fixture();
        let source_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let main_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        let history = app_state(&app, cx, |app| app.history.clone());
        let commit_index = history
            .iter()
            .position(|commit| commit.oid == source_oid)
            .expect("feature commit in the selected branch history");
        click(cx, leaked_selector("commit-row", commit_index));
        assert_eq!(
            app_state(&app, cx, |app| app.selected_commit.clone()),
            Some(source_oid.clone())
        );
        assert!(cx.debug_bounds("commit-actions").is_some());
        assert!(cx.debug_bounds("cherry-pick-commit-button").is_some());
        assert!(cx.debug_bounds("revert-commit-button").is_some());

        click(cx, "cherry-pick-commit-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationStart::CherryPick {
                commit_oid: source_oid.clone(),
                allow_empty: false,
            })
        );
        assert_eq!(pending.1, opened.revision);
        assert!(cx.debug_bounds("start-operation-confirmation").is_some());
        assert_eq!(repository.head_oid(), main_oid);

        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let finished = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
                app.pending_operation_start.clone(),
                app.selected_commit.clone(),
            )
        });
        assert!(
            finished.0.is_none(),
            "cherry-pick start failed: {:?}",
            finished.0
        );
        assert_eq!(finished.3, None);
        assert_eq!(finished.4, None);
        let view = finished.1.expect("repository after cherry-pick");
        assert_eq!(view.operation, None);
        assert!(view.files.is_empty());
        assert_eq!(view.branch.head.as_deref(), Some("main"));
        assert!(view.revision > opened.revision);
        assert_eq!(finished.2[0].subject, "feature work");
        assert_eq!(finished.2[0].parent_oids, vec![main_oid.clone()]);
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), main_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "3");
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/feature"]),
            source_oid
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("feature.txt"))
                .expect("read cherry-picked file"),
            "feature work\n"
        );
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn revert_selected_commit_requires_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = revert_ui_fixture();
        let target_oid = repository.git(&["rev-parse", "HEAD^"]);
        let head_before = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let history = app_state(&app, cx, |app| app.history.clone());
        let commit_index = history
            .iter()
            .position(|commit| commit.oid == target_oid)
            .expect("older commit in history");
        click(cx, leaked_selector("commit-row", commit_index));
        assert_eq!(
            app_state(&app, cx, |app| app.selected_commit.clone()),
            Some(target_oid.clone())
        );
        assert!(cx.debug_bounds("revert-commit-button").is_some());

        click(cx, "revert-commit-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationStart::Revert {
                commit_oid: target_oid.clone()
            })
        );
        assert_eq!(pending.1, opened.revision);
        assert!(cx.debug_bounds("start-operation-confirmation").is_some());
        assert_eq!(repository.head_oid(), head_before);

        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let finished = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
                app.pending_operation_start.clone(),
                app.selected_commit.clone(),
            )
        });
        assert!(
            finished.0.is_none(),
            "revert start failed: {:?}",
            finished.0
        );
        assert_eq!(finished.3, None);
        assert_eq!(finished.4, None);
        let view = finished.1.expect("repository after revert");
        assert_eq!(view.operation, None);
        assert!(view.files.is_empty());
        assert_eq!(view.branch.head.as_deref(), Some("main"));
        assert!(view.revision > opened.revision);
        assert_eq!(finished.2[0].subject, "Revert \"add feature\"");
        assert_eq!(finished.2[0].parent_oids, vec![head_before.clone()]);
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), head_before);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        assert!(!repository.path().join("feature.txt").exists());
        assert!(repository.path().join("later.txt").exists());
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn conflict_combined_diff_mode_via_gpui(cx: &mut TestAppContext) {
        let repository = conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "conflict.txt" && file.conflicted)
            .expect("conflicted file in view");

        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);
        let stage_state = app_state(&app, cx, |app| {
            (
                app.conflict.clone(),
                app.conflict_show_combined_diff,
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert!(!stage_state.1, "Stages is the default conflict view");
        let details = stage_state.0.expect("conflict details");
        assert!(!details.combined_diff.is_binary);
        assert!(!details.combined_diff.unmerged_path);
        assert_eq!(details.combined_diff.hunks.len(), 1);
        assert_eq!(
            details.combined_diff.hunks[0].header,
            "@@@ -1,1 -1,1 +1,5 @@@"
        );
        assert!(
            details.combined_diff.hunks[0]
                .lines
                .iter()
                .any(|line| line.prefix == "++" && line.content == "<<<<<<< HEAD")
        );
        assert!(cx.debug_bounds("conflict-mode-stages").is_some());
        assert!(cx.debug_bounds("conflict-mode-combined").is_some());
        assert!(cx.debug_bounds("conflict-stage-base").is_some());
        assert!(cx.debug_bounds("combined-diff").is_none());

        let revision = stage_state.2;
        click(cx, "conflict-mode-combined");
        let combined_state = app_state(&app, cx, |app| {
            (
                app.conflict_show_combined_diff,
                app.conflict.clone(),
                app.repository.as_ref().unwrap().revision,
                app.working,
                app.error.clone(),
            )
        });
        assert!(combined_state.0);
        assert_eq!(combined_state.1, Some(details));
        assert_eq!(
            combined_state.2, revision,
            "switching conflict views must not run Git or publish a snapshot"
        );
        assert!(!combined_state.3);
        assert_eq!(
            combined_state.4.as_ref().map(|error| error.code.clone()),
            Some("git_command_failed".to_owned()),
            "switching views must leave the failed-merge error untouched"
        );
        assert!(cx.debug_bounds("combined-diff").is_some());
        assert!(cx.debug_bounds("conflict-stage-base").is_none());

        click(cx, "conflict-mode-stages");
        let stages_state = app_state(&app, cx, |app| {
            (
                app.conflict_show_combined_diff,
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert!(!stages_state.0);
        assert_eq!(stages_state.1, revision);
        assert!(cx.debug_bounds("conflict-stage-base").is_some());
        assert!(cx.debug_bounds("combined-diff").is_none());
    }

    #[gpui::test]
    async fn take_conflict_sides_require_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "conflict.txt" && file.conflicted)
            .expect("conflicted file in view");
        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);

        let initial_state = app_state(&app, cx, |app| {
            (
                app.repository.as_ref().unwrap().revision,
                app.conflict.clone(),
                app.pending_conflict_side.clone(),
            )
        });
        let initial_revision = initial_state.0;
        let initial_details = initial_state.1.expect("conflict details");
        assert_eq!(initial_state.2, None);
        assert!(initial_details.worktree_has_conflict_markers);
        assert!(cx.debug_bounds("conflict-side-actions").is_some());
        assert!(cx.debug_bounds("take-ours-button").is_some());
        assert!(cx.debug_bounds("take-theirs-button").is_some());
        assert!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read initial conflict")
                .contains("<<<<<<<")
        );

        click(cx, "take-ours-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_conflict_side.clone(),
                app.repository.as_ref().unwrap().revision,
                app.pending_operation_start.clone(),
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingConflictSide {
                path: "conflict.txt".into(),
                stage: ConflictStageViewKind::Ours,
            })
        );
        assert_eq!(pending.1, initial_revision);
        assert_eq!(pending.2, None);
        assert!(cx.debug_bounds("take-conflict-side-confirmation").is_some());
        assert!(cx.debug_bounds("confirm-take-conflict-side").is_some());
        assert!(cx.debug_bounds("cancel-take-conflict-side").is_some());
        assert!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict while confirmation is open")
                .contains("<<<<<<<"),
            "opening the confirmation must not change the worktree"
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );

        click(cx, "cancel-take-conflict-side");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_conflict_side.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, initial_revision);
        assert_eq!(cx.debug_bounds("take-conflict-side-confirmation"), None);
        assert!(cx.debug_bounds("take-ours-button").is_some());
        assert!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict after cancel")
                .contains("<<<<<<<")
        );

        click(cx, "take-ours-button");
        click(cx, "confirm-take-conflict-side");
        assert_idle(&app, cx);
        let after_ours = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
                app.pending_conflict_side.clone(),
            )
        });
        assert!(
            after_ours.0.is_none(),
            "take ours failed: {:?}",
            after_ours.0
        );
        assert_eq!(after_ours.3, None);
        let ours_view = after_ours.1.expect("repository after taking ours");
        assert_eq!(
            ours_view.operation,
            Some(RepositoryOperationView::Merge),
            "taking a side must not complete the merge"
        );
        assert!(
            ours_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted),
            "the index must still be unmerged for Mark resolved"
        );
        assert!(ours_view.revision > initial_revision);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after taking ours"),
            "main\n"
        );
        let ours_details = after_ours.2.expect("conflict details after taking ours");
        assert_eq!(ours_details.stages.len(), 3);
        assert!(!ours_details.worktree_has_conflict_markers);
        assert!(cx.debug_bounds("conflict-side-actions").is_some());
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );

        click(cx, "take-theirs-button");
        let theirs_pending = app_state(&app, cx, |app| app.pending_conflict_side.clone());
        assert_eq!(
            theirs_pending,
            Some(PendingConflictSide {
                path: "conflict.txt".into(),
                stage: ConflictStageViewKind::Theirs,
            })
        );
        click(cx, "confirm-take-conflict-side");
        assert_idle(&app, cx);
        let after_theirs = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
            )
        });
        assert!(
            after_theirs.0.is_none(),
            "take theirs failed: {:?}",
            after_theirs.0
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after taking theirs"),
            "feature\n"
        );
        let theirs_view = after_theirs.1.expect("repository after taking theirs");
        assert_eq!(theirs_view.operation, Some(RepositoryOperationView::Merge));
        assert!(
            theirs_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert!(!after_theirs.2.unwrap().worktree_has_conflict_markers);
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );

        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(resolved.0.is_none());
        let resolved_view = resolved.1.expect("repository after Mark resolved");
        assert!(resolved_view.files.iter().all(|file| !file.conflicted));
        assert_eq!(
            resolved_view.operation,
            Some(RepositoryOperationView::Merge)
        );
    }

    #[gpui::test]
    async fn conflict_editor_saves_confirmed_draft_and_requires_mark_resolved_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "conflict.txt" && file.conflicted)
            .expect("conflicted file in view");
        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);

        let initial = app_state(&app, cx, |app| {
            (
                app.repository.as_ref().unwrap().revision,
                app.conflict.clone(),
                app.conflict_editor_path.clone(),
                app.conflict_editor_baseline.clone(),
                app.pending_conflict_save.clone(),
            )
        });
        let initial_revision = initial.0;
        let initial_details = initial.1.expect("conflict details");
        let initial_editor =
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone());
        assert_eq!(initial.2.as_deref(), Some("conflict.txt"));
        assert_eq!(
            initial.3,
            Some(ConflictEditorBaseline::Text(initial_editor.clone()))
        );
        assert_eq!(initial.4, None);
        assert_eq!(
            initial_details.worktree_text.as_deref(),
            Some(initial_editor.as_str()),
            "the editor must load the current worktree text"
        );
        assert!(initial_details.worktree_present);
        assert!(!initial_details.worktree_is_binary);
        assert!(initial_details.worktree_has_conflict_markers);
        assert!(initial_editor.contains("<<<<<<<"));
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read initial worktree file"),
            initial_editor
        );
        assert!(cx.debug_bounds("conflict-editor").is_some());
        assert!(cx.debug_bounds("conflict-editor-input").is_some());
        assert!(cx.debug_bounds("save-conflict-draft-button").is_some());
        assert!(cx.debug_bounds("discard-conflict-draft-button").is_some());
        assert_eq!(cx.debug_bounds("conflict-save-confirmation"), None);

        scroll_into_view(cx, "save-conflict-draft-button", "conflict-details");
        click(cx, "save-conflict-draft-button");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_conflict_save.clone()),
            None,
            "a clean draft has nothing to save"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision),
            initial_revision
        );

        scroll_into_view(cx, "conflict-editor-input", "conflict-details");
        click_editor_start(cx, "conflict-editor-input");
        cx.simulate_input("UNSAVED ");
        assert_idle(&app, cx);
        let with_prefix = app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone());
        assert_eq!(with_prefix, format!("UNSAVED {initial_editor}"));
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after typing"),
            initial_editor,
            "typing in the editor must not write to disk"
        );

        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let blocked_refresh = app_state(&app, cx, |app| {
            (
                app.repository.as_ref().unwrap().revision,
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert_eq!(blocked_refresh.0, initial_revision);
        assert_eq!(
            blocked_refresh.1.as_ref().map(|error| error.code.as_str()),
            Some("invalid_input")
        );
        assert!(blocked_refresh.2.contains("Unsaved conflict edits"));
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            with_prefix,
            "blocking a refresh must keep the draft"
        );
        assert!(cx.debug_bounds("conflict-editor").is_some());

        scroll_into_view(cx, "take-ours-button", "conflict-details");
        click(cx, "take-ours-button");
        assert_idle(&app, cx);
        let blocked_side = app_state(&app, cx, |app| {
            (
                app.pending_conflict_side.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(blocked_side.0, None);
        assert_eq!(blocked_side.1, initial_revision);
        assert_eq!(cx.debug_bounds("take-conflict-side-confirmation"), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after blocked side action"),
            initial_editor,
            "an unsaved draft must block Take side"
        );
        click(cx, "quit-merge-button");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_operation_control),
            None,
            "an unsaved draft must block quitting the operation"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision),
            initial_revision
        );
        assert_eq!(cx.debug_bounds("confirm-quit-merge"), None);
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            with_prefix,
            "blocking quit must keep the draft"
        );

        scroll_into_view(cx, "save-conflict-draft-button", "conflict-details");
        click(cx, "save-conflict-draft-button");
        let pending_save = app_state(&app, cx, |app| {
            (
                app.pending_conflict_save.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(
            pending_save.0,
            Some(PendingConflictSave {
                path: "conflict.txt".into(),
                text: with_prefix.clone(),
            })
        );
        assert_eq!(pending_save.1, initial_revision);
        assert!(cx.debug_bounds("conflict-save-confirmation").is_some());
        assert!(cx.debug_bounds("confirm-save-conflict-draft").is_some());
        assert!(cx.debug_bounds("cancel-save-conflict-draft").is_some());
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree while save is unconfirmed"),
            initial_editor
        );

        scroll_into_view(cx, "cancel-save-conflict-draft", "conflict-details");
        click(cx, "cancel-save-conflict-draft");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_conflict_save.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, initial_revision);
        assert_eq!(cx.debug_bounds("conflict-save-confirmation"), None);
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            with_prefix,
            "cancelling the save must keep the draft"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after cancelling save"),
            initial_editor
        );

        scroll_into_view(cx, "discard-conflict-draft-button", "conflict-details");
        click(cx, "discard-conflict-draft-button");
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            initial_editor,
            "Discard draft restores the worktree baseline"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision),
            initial_revision
        );
        assert_eq!(cx.debug_bounds("conflict-save-confirmation"), None);

        scroll_into_view(cx, "conflict-editor-input", "conflict-details");
        click_editor_start(cx, "conflict-editor-input");
        cx.simulate_keystrokes("home");
        for _ in 0..initial_editor.chars().count() {
            cx.simulate_keystrokes("delete");
        }
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            "",
            "the editor must be empty before typing the resolution"
        );
        cx.simulate_input("resolved in app");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("second line");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let final_text = "resolved in app\nsecond line\n";
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            final_text
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree before saving the resolution"),
            initial_editor
        );

        scroll_into_view(cx, "save-conflict-draft-button", "conflict-details");
        click(cx, "save-conflict-draft-button");
        scroll_into_view(cx, "confirm-save-conflict-draft", "conflict-details");
        click(cx, "confirm-save-conflict-draft");
        assert_idle(&app, cx);
        let saved = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
                app.pending_conflict_save.clone(),
                app.conflict_editor_path.clone(),
                app.conflict_editor_baseline.clone(),
            )
        });
        assert!(
            saved.0.is_none(),
            "saving the conflict failed: {:?}",
            saved.0
        );
        let saved_view = saved.1.expect("repository after saving the conflict draft");
        assert!(saved_view.revision > initial_revision);
        assert_eq!(saved_view.operation, Some(RepositoryOperationView::Merge));
        assert!(
            saved_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted),
            "saving text must not silently mark the conflict resolved"
        );
        assert_eq!(saved.3, None);
        assert_eq!(saved.4.as_deref(), Some("conflict.txt"));
        assert_eq!(
            saved.5,
            Some(ConflictEditorBaseline::Text(final_text.to_owned()))
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read saved conflict resolution"),
            final_text
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt",
            "the index must remain unmerged until Mark resolved"
        );
        let saved_details = saved.2.expect("refreshed conflict details after save");
        assert_eq!(
            saved_details.worktree_text.as_deref(),
            Some(final_text),
            "the editor must reload the saved working-tree text"
        );
        assert!(!saved_details.worktree_has_conflict_markers);
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            final_text
        );
        assert!(cx.debug_bounds("conflict-editor").is_some());
        assert_eq!(cx.debug_bounds("conflict-save-confirmation"), None);

        click(cx, "resolve-button-0");
        assert_idle(&app, cx);
        let resolved = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
                app.conflict_editor_path.clone(),
                app.diff_staged,
            )
        });
        assert!(resolved.0.is_none());
        let resolved_view = resolved.1.expect("repository after Mark resolved");
        assert!(resolved_view.files.iter().all(|file| !file.conflicted));
        assert_eq!(
            resolved_view.operation,
            Some(RepositoryOperationView::Merge)
        );
        assert_eq!(resolved.2, None);
        assert_eq!(resolved.3, None);
        assert_eq!(resolved.4, Some(true));
        assert_eq!(cx.debug_bounds("conflict-editor"), None);
        assert!(cx.debug_bounds("continue-merge-button").is_some());

        click(cx, "continue-merge-button");
        assert_idle(&app, cx);
        let merged = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
            )
        });
        assert!(merged.0.is_none(), "continue merge failed: {:?}", merged.0);
        let merged_view = merged.1.expect("merged repository");
        assert_eq!(merged_view.operation, None);
        assert!(merged_view.files.is_empty());
        assert_eq!(merged.2[0].parent_oids.len(), 2);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read merged in-app resolution"),
            final_text
        );
    }

    #[gpui::test]
    async fn conflict_editor_preserves_draft_when_save_detects_external_drift(
        cx: &mut TestAppContext,
    ) {
        let repository = conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "conflict.txt" && file.conflicted)
            .expect("conflicted file in view");
        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);

        let initial_revision = app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision);
        scroll_into_view(cx, "conflict-editor-input", "conflict-details");
        click_editor_start(cx, "conflict-editor-input");
        cx.simulate_input("MY DRAFT ");
        assert_idle(&app, cx);
        let draft = app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone());
        assert!(draft.starts_with("MY DRAFT <<<<<<<"));

        scroll_into_view(cx, "save-conflict-draft-button", "conflict-details");
        click(cx, "save-conflict-draft-button");
        assert!(matches!(
            app_state(&app, cx, |app| app.pending_conflict_save.clone()),
            Some(PendingConflictSave { .. })
        ));

        // Another tool changes the conflicted file after the editor loaded it.
        // `git status` remains `UU`, so only the content baseline can detect it.
        let external_text = "edited by another tool\n";
        repository.write("conflict.txt", external_text);
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );
        scroll_into_view(cx, "confirm-save-conflict-draft", "conflict-details");
        click(cx, "confirm-save-conflict-draft");
        assert_idle(&app, cx);
        let failed = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict.clone(),
                app.pending_conflict_save.clone(),
                app.conflict_editor_path.clone(),
                app.conflict_editor_baseline.clone(),
            )
        });
        assert_eq!(
            failed.0.as_ref().map(|error| error.code.as_str()),
            Some("stale_state"),
            "an external content change must reject the save"
        );
        assert_eq!(failed.3, None);
        let refreshed = failed.1.expect("repository after the rejected save");
        assert!(refreshed.revision > initial_revision);
        assert_eq!(refreshed.operation, Some(RepositoryOperationView::Merge));
        assert!(
            refreshed
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read externally edited conflict"),
            external_text
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );
        let refreshed_details = failed.2.expect("conflict details after the rejected save");
        assert_eq!(
            refreshed_details.worktree_text.as_deref(),
            Some(external_text)
        );
        assert_eq!(failed.4.as_deref(), Some("conflict.txt"));
        assert_eq!(
            failed.5,
            Some(ConflictEditorBaseline::Text(external_text.to_owned())),
            "the draft must be preserved and compared with the refreshed disk baseline"
        );
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            draft,
            "a stale save failure must not erase the user's draft"
        );
        assert!(cx.debug_bounds("conflict-editor").is_some());

        // Retrying explicitly uses the refreshed revision and baseline; it is
        // never an automatic replay of the rejected write.
        scroll_into_view(cx, "save-conflict-draft-button", "conflict-details");
        click(cx, "save-conflict-draft-button");
        let retry_pending = app_state(&app, cx, |app| app.pending_conflict_save.clone());
        assert_eq!(
            retry_pending,
            Some(PendingConflictSave {
                path: "conflict.txt".into(),
                text: draft.clone(),
            })
        );
        scroll_into_view(cx, "confirm-save-conflict-draft", "conflict-details");
        click(cx, "confirm-save-conflict-draft");
        assert_idle(&app, cx);
        let saved = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.conflict_editor_baseline.clone(),
            )
        });
        assert!(saved.0.is_none(), "retry failed: {:?}", saved.0);
        let saved_view = saved.1.expect("repository after the explicit retry");
        assert!(saved_view.revision > refreshed.revision);
        assert_eq!(saved_view.operation, Some(RepositoryOperationView::Merge));
        assert!(
            saved_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after the retried save"),
            draft
        );
        assert_eq!(
            saved.2,
            Some(ConflictEditorBaseline::Text(draft.clone())),
            "a successful save establishes a new baseline"
        );
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            draft
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );
    }

    #[gpui::test]
    async fn binary_worktree_conflict_does_not_open_the_text_editor_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = binary_conflicted_merge_fixture();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        let conflict_index = conflicted
            .files
            .iter()
            .position(|file| file.path == "bin.dat" && file.conflicted)
            .expect("conflicted binary file in view");
        click(cx, leaked_selector("file-select", conflict_index));
        assert_idle(&app, cx);
        let state = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.conflict.clone(),
                app.conflict_editor_path.clone(),
                app.conflict_editor_baseline.clone(),
            )
        });
        assert_eq!(
            state.0.as_ref().map(|error| error.code.as_str()),
            Some("git_command_failed"),
            "selecting the conflict must not clear the paused merge error"
        );
        let details = state.1.expect("binary conflict details");
        assert!(details.worktree_present);
        assert!(details.worktree_is_binary);
        assert!(details.worktree_text.is_none());
        assert_eq!(state.2, None);
        assert_eq!(state.3, None);
        assert_eq!(
            app.read_with(cx, |app, cx| app.conflict_editor_value.read(cx).clone()),
            ""
        );
        assert!(cx.debug_bounds("conflict-editor-unavailable").is_some());
        assert_eq!(cx.debug_bounds("conflict-editor"), None);
        assert_eq!(cx.debug_bounds("conflict-editor-input"), None);
        assert_eq!(cx.debug_bounds("save-conflict-draft-button"), None);
        assert_eq!(cx.debug_bounds("discard-conflict-draft-button"), None);
    }

    #[gpui::test]
    async fn cherry_pick_skip_requires_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_conflict_fixture();
        let head_before = repository.head_oid();
        let marker_before = fs::read_to_string(repository.path().join("conflict.txt"))
            .expect("read conflicted cherry-pick worktree");
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let initial = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_operation_control,
            )
        });
        assert!(
            initial.0.is_none(),
            "opening the paused pick failed: {:?}",
            initial.0
        );
        let view = initial.1.expect("conflicted repository");
        let initial_revision = view.revision;
        assert_eq!(view.operation, Some(RepositoryOperationView::CherryPick));
        assert!(
            view.files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted)
        );
        assert_eq!(initial.2, None);
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("skip-cherry-pick-button").is_some());
        assert!(cx.debug_bounds("quit-cherry-pick-button").is_some());
        assert!(cx.debug_bounds("abort-cherry-pick-button").is_some());

        click(cx, "skip-cherry-pick-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationControl::Skip(
                RepositoryOperationView::CherryPick
            ))
        );
        assert_eq!(pending.1, initial_revision);
        assert_eq!(pending.2, Some(RepositoryOperationView::CherryPick));
        assert!(cx.debug_bounds("confirm-skip-cherry-pick").is_some());
        assert!(cx.debug_bounds("cancel-skip-cherry-pick").is_some());
        assert_eq!(repository.head_oid(), head_before);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict during skip confirmation"),
            marker_before,
            "opening the skip confirmation must not change the worktree"
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );

        click(cx, "cancel-skip-cherry-pick");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, initial_revision);
        assert_eq!(cancelled.2, Some(RepositoryOperationView::CherryPick));
        assert_eq!(cx.debug_bounds("confirm-skip-cherry-pick"), None);
        assert_eq!(repository.head_oid(), head_before);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict after cancelling skip"),
            marker_before
        );

        click(cx, "skip-cherry-pick-button");
        click(cx, "confirm-skip-cherry-pick");
        assert_idle(&app, cx);
        let skipped = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_operation_control,
            )
        });
        assert!(skipped.0.is_none(), "skip failed: {:?}", skipped.0);
        let skipped_view = skipped
            .1
            .expect("repository after skipping the cherry-pick");
        assert!(skipped_view.revision > initial_revision);
        assert_eq!(skipped_view.operation, None);
        assert!(skipped_view.files.is_empty());
        assert_eq!(skipped.2, None);
        assert_eq!(repository.head_oid(), head_before);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "2");
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after skipped cherry-pick"),
            "main\n"
        );
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(cx.debug_bounds("skip-cherry-pick-button"), None);
    }

    #[gpui::test]
    async fn merge_quit_requires_confirmation_and_leaves_conflicts_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = conflicted_merge_fixture();
        let head_before = repository.head_oid();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature/conflict")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        click(cx, "merge-branch");
        assert_idle(&app, cx);
        let conflicted =
            app_state(&app, cx, |app| app.repository.clone()).expect("conflicted repository");
        assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
        let initial_revision = conflicted.revision;
        let marker_before = fs::read_to_string(repository.path().join("conflict.txt"))
            .expect("read conflicted merge worktree");
        assert!(cx.debug_bounds("skip-merge-button").is_none());
        assert!(cx.debug_bounds("quit-merge-button").is_some());

        click(cx, "quit-merge-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationControl::Quit(
                RepositoryOperationView::Merge
            ))
        );
        assert_eq!(pending.1, initial_revision);
        assert_eq!(pending.2, Some(RepositoryOperationView::Merge));
        assert!(cx.debug_bounds("confirm-quit-merge").is_some());
        assert!(cx.debug_bounds("cancel-quit-merge").is_some());
        assert_eq!(repository.head_oid(), head_before);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict during quit confirmation"),
            marker_before
        );

        click(cx, "cancel-quit-merge");
        let cancelled = app_state(&app, cx, |app| {
            (
                app.pending_operation_control,
                app.repository.as_ref().unwrap().revision,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(cancelled.0, None);
        assert_eq!(cancelled.1, initial_revision);
        assert_eq!(cancelled.2, Some(RepositoryOperationView::Merge));
        assert_eq!(cx.debug_bounds("confirm-quit-merge"), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read conflict after cancelling quit"),
            marker_before
        );

        click(cx, "quit-merge-button");
        click(cx, "confirm-quit-merge");
        assert_idle(&app, cx);
        let quit = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.pending_operation_control,
            )
        });
        assert!(quit.0.is_none(), "quit merge failed: {:?}", quit.0);
        let quit_view = quit.1.expect("repository after quitting the merge");
        assert!(quit_view.revision > initial_revision);
        assert_eq!(quit_view.operation, None);
        assert_eq!(quit_view.branch.head.as_deref(), Some("main"));
        assert_eq!(quit.2, None);
        assert!(
            quit_view
                .files
                .iter()
                .any(|file| file.path == "conflict.txt" && file.conflicted),
            "quit must leave the conflict for external recovery"
        );
        assert_eq!(repository.head_oid(), head_before);
        assert_eq!(
            fs::read_to_string(repository.path().join("conflict.txt"))
                .expect("read worktree after quitting merge"),
            marker_before
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "conflict.txt"]),
            "UU conflict.txt"
        );
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(cx.debug_bounds("quit-merge-button"), None);
        assert_eq!(cx.debug_bounds("continue-merge-button"), None);
    }

    #[gpui::test]
    async fn cherry_pick_allow_empty_option_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_empty_ui_fixture();
        let main_oid = repository.head_oid();
        let main_tree = repository.git(&["rev-parse", "main^{tree}"]);
        let target_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        let history = app_state(&app, cx, |app| app.history.clone());
        let commit_index = history
            .iter()
            .position(|commit| commit.oid == target_oid)
            .expect("empty feature commit in feature history");
        click(cx, leaked_selector("commit-row", commit_index));
        let selected = app_state(&app, cx, |app| {
            (
                app.selected_commit.clone(),
                app.cherry_pick_allow_empty,
                app.repository.as_ref().unwrap().operation,
            )
        });
        assert_eq!(selected.0.as_deref(), Some(target_oid.as_str()));
        assert!(!selected.1);
        assert_eq!(selected.2, None);
        assert!(cx.debug_bounds("cherry-pick-allow-empty-toggle").is_some());

        click(cx, "cherry-pick-allow-empty-toggle");
        assert!(app_state(&app, cx, |app| app.cherry_pick_allow_empty));
        click(cx, "cherry-pick-allow-empty-toggle");
        assert!(!app_state(&app, cx, |app| app.cherry_pick_allow_empty));
        click(cx, "cherry-pick-allow-empty-toggle");
        assert!(app_state(&app, cx, |app| app.cherry_pick_allow_empty));

        click(cx, "cherry-pick-commit-button");
        let pending = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.repository.as_ref().unwrap().revision,
            )
        });
        assert_eq!(
            pending.0,
            Some(PendingOperationStart::CherryPick {
                commit_oid: target_oid.clone(),
                allow_empty: true,
            })
        );
        assert!(cx.debug_bounds("start-operation-confirmation").is_some());
        assert_eq!(repository.head_oid(), main_oid);
        click(cx, "cancel-start-operation");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_operation_start.clone()),
            None
        );
        assert!(app_state(&app, cx, |app| app.cherry_pick_allow_empty));

        click(cx, "cherry-pick-commit-button");
        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let completed = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_commit.clone(),
                app.cherry_pick_allow_empty,
                app.history.clone(),
                app.pending_operation_start.clone(),
            )
        });
        assert!(
            completed.0.is_none(),
            "allow-empty cherry-pick failed: {:?}",
            completed.0
        );
        let view = completed.1.expect("repository after empty cherry-pick");
        assert_eq!(view.operation, None);
        assert!(view.files.is_empty());
        assert_eq!(completed.2, None);
        assert!(!completed.3);
        assert_eq!(completed.5, None);
        assert_eq!(completed.4[0].subject, "empty feature work");
        assert_eq!(completed.4[0].parent_oids, vec![main_oid.clone()]);
        assert_ne!(repository.head_oid(), main_oid);
        assert_eq!(repository.git(&["rev-parse", "HEAD^"]), main_oid);
        assert_eq!(repository.git(&["rev-parse", "HEAD^{tree}"]), main_tree);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "3");
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/feature"]),
            target_oid
        );
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn cherry_pick_range_shift_selection_and_confirmation_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_range_ui_fixture();
        let main_oid = repository.head_oid();
        let source_oid = repository.git(&["rev-parse", "refs/heads/feature"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        assert_idle(&app, cx);
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let feature_index = branches
            .iter()
            .position(|branch| branch.name == "feature")
            .expect("feature branch in list");
        click(cx, leaked_selector("branch-row", feature_index));
        assert_idle(&app, cx);
        let history = app_state(&app, cx, |app| app.history.clone());
        let range_one_index = history
            .iter()
            .position(|commit| commit.subject == "range one")
            .expect("oldest range commit in feature history");
        let range_two_index = history
            .iter()
            .position(|commit| commit.subject == "range two")
            .expect("middle range commit in feature history");
        let range_one_oid = history[range_one_index].oid.clone();
        let range_two_oid = history[range_two_index].oid.clone();

        click(cx, leaked_selector("commit-row", range_two_index));
        let single = app_state(&app, cx, |app| {
            (
                app.selected_commit.clone(),
                app.selected_commit_range.clone(),
            )
        });
        assert_eq!(single.0.as_deref(), Some(range_two_oid.as_str()));
        assert_eq!(single.1, None);
        assert!(cx.debug_bounds("revert-commit-button").is_some());
        assert_eq!(cx.debug_bounds("cherry-pick-range-info"), None);

        let range_one_selector = leaked_selector("commit-row", range_one_index);
        scroll_into_view(cx, range_one_selector, "history-scroll");
        click_with_modifiers(cx, range_one_selector, Modifiers::shift());
        let ranged = app_state(&app, cx, |app| {
            (
                app.selected_commit.clone(),
                app.selected_commit_range.clone(),
                app.pending_operation_start.clone(),
                app.cherry_pick_allow_empty,
            )
        });
        assert_eq!(ranged.0.as_deref(), Some(range_two_oid.as_str()));
        assert_eq!(
            ranged.1,
            Some(vec![range_one_oid.clone(), range_two_oid.clone()]),
            "the range is stored oldest-to-newest even when the first click was newer"
        );
        assert_eq!(ranged.2, None);
        assert!(!ranged.3);
        assert!(cx.debug_bounds("cherry-pick-range-info").is_some());
        assert_eq!(cx.debug_bounds("revert-commit-button"), None);
        assert!(cx.debug_bounds("cherry-pick-commit-button").is_some());

        click(cx, "cherry-pick-commit-button");
        let pending = app_state(&app, cx, |app| app.pending_operation_start.clone());
        assert_eq!(
            pending,
            Some(PendingOperationStart::CherryPickRange {
                commit_oids: vec![range_one_oid.clone(), range_two_oid.clone()],
                allow_empty: false,
            })
        );
        assert!(cx.debug_bounds("start-operation-confirmation").is_some());
        assert_eq!(repository.head_oid(), main_oid);
        click(cx, "cancel-start-operation");
        let after_cancel = app_state(&app, cx, |app| {
            (
                app.pending_operation_start.clone(),
                app.selected_commit.clone(),
                app.selected_commit_range.clone(),
            )
        });
        assert_eq!(after_cancel.0, None);
        assert_eq!(after_cancel.1.as_deref(), Some(range_two_oid.as_str()));
        assert_eq!(
            after_cancel.2,
            Some(vec![range_one_oid.clone(), range_two_oid.clone()])
        );
        assert_eq!(repository.head_oid(), main_oid);

        click(cx, "cherry-pick-allow-empty-toggle");
        assert!(app_state(&app, cx, |app| app.cherry_pick_allow_empty));
        click(cx, "cherry-pick-commit-button");
        let pending_with_empty = app_state(&app, cx, |app| app.pending_operation_start.clone());
        assert_eq!(
            pending_with_empty,
            Some(PendingOperationStart::CherryPickRange {
                commit_oids: vec![range_one_oid.clone(), range_two_oid.clone()],
                allow_empty: true,
            })
        );
        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let completed = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.selected_commit.clone(),
                app.selected_commit_range.clone(),
                app.cherry_pick_allow_empty,
                app.history.clone(),
                app.pending_operation_start.clone(),
            )
        });
        assert!(
            completed.0.is_none(),
            "range cherry-pick failed: {:?}",
            completed.0
        );
        let view = completed.1.expect("repository after the range cherry-pick");
        assert_eq!(view.operation, None);
        assert!(view.files.is_empty());
        assert_eq!(view.branch.head.as_deref(), Some("main"));
        assert_eq!(completed.2, None);
        assert_eq!(completed.3, None);
        assert!(!completed.4);
        assert_eq!(completed.6, None);
        assert_eq!(
            completed
                .5
                .iter()
                .map(|commit| commit.subject.as_str())
                .collect::<Vec<_>>(),
            vec!["range two", "range one", "main work", "base"]
        );
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "range two\nrange one\nmain work\nbase"
        );
        assert_eq!(repository.git(&["rev-parse", "HEAD~2"]), main_oid);
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/feature"]),
            source_oid
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(
            fs::read_to_string(repository.path().join("a.txt")).expect("read range one file"),
            "range one\n"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("b.txt")).expect("read range two file"),
            "range two\n"
        );
        assert!(
            !repository.path().join("c.txt").exists(),
            "the commit above the selected range must not be picked"
        );
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("cherry-pick-range-info"), None);
        assert_eq!(cx.debug_bounds("start-operation-confirmation"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn stale_commit_refreshes_without_retrying(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let initial_oid = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let revision_before_stage = opened.revision;

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        click(cx, "stage-button-0");
        assert_idle(&app, cx);
        click(cx, "commit-message-input");
        cx.simulate_input("Do not replay this commit");
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            "Do not replay this commit"
        );

        // Another process changes the repository after the UI snapshot was
        // taken. The revision in DesktopApp is now stale even though the
        // index still contains the earlier staged change.
        repository.write("external.txt", "written outside the app\n");
        let revision_before_commit =
            app_state(&app, cx, |app| app.repository.as_ref().unwrap().revision);
        assert!(revision_before_commit > revision_before_stage);

        click(cx, "commit-button");
        assert_idle(&app, cx);

        let failed = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.history.clone(),
                app.writing,
            )
        });
        let error = failed.0.expect("stale commit must surface an error");
        assert_eq!(error.code, "stale_state");
        assert!(!failed.3);

        let refreshed = failed
            .1
            .expect("repository remains visible after the failure");
        assert!(
            refreshed.revision > revision_before_commit,
            "a failed write must trigger a fresh repository snapshot"
        );
        let external = refreshed
            .files
            .iter()
            .find(|file| file.path == "external.txt")
            .expect("refresh must reveal the external untracked file");
        assert!(external.unstaged);
        assert!(
            !external.staged,
            "the failed write must not be replayed against the refreshed state"
        );
        let tracked = refreshed
            .files
            .iter()
            .find(|file| file.path == "tracked.txt")
            .expect("previously staged tracked file");
        assert!(tracked.staged && !tracked.unstaged);

        assert_eq!(repository.head_oid(), initial_oid);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(failed.2.len(), 1);
        assert_eq!(failed.2[0].oid, initial_oid);
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            "Do not replay this commit",
            "a failed commit keeps the message so the user can decide what to do"
        );

        // Settling again must not create hidden retries or background writes.
        cx.run_until_parked();
        assert_eq!(repository.head_oid(), initial_oid);
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "external.txt"]),
            "?? external.txt"
        );
        assert_eq!(
            app_state(&app, cx, |app| app
                .error
                .as_ref()
                .map(|error| error.code.clone())),
            Some("stale_state".to_owned())
        );
    }

    #[gpui::test]
    async fn rebase_edit_pause_banner_explains_and_hides_skip_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let output =
            start_interactive_rebase_ui(&repository, &rewrite_first_todo_action("edit"), "true");
        assert!(
            output.status.success(),
            "interactive edit rebase failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            opened.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Edit)
        );
        assert_eq!(opened.branch.head, None);
        assert!(opened.branch.detached);
        assert!(cx.debug_bounds("rebase-pause-edit").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        assert!(cx.debug_bounds("abort-rebase-button").is_some());

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "edit Continue failed: {error:?}");
        let view = view.expect("repository after continuing an edit stop");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 3\nfeature 2\nfeature 1\nmain change"
        );
    }

    #[gpui::test]
    async fn rebase_break_pause_banner_explains_and_hides_skip_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let output =
            start_interactive_rebase_ui(&repository, &insert_break_after_first_todo(), "true");
        assert!(
            output.status.success(),
            "interactive break rebase failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(
            opened.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Break)
        );
        assert!(cx.debug_bounds("rebase-pause-break").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "break Continue failed: {error:?}");
        let view = view.expect("repository after continuing a break");
        assert_eq!(view.operation, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 3\nfeature 2\nfeature 1\nmain change"
        );
    }

    #[gpui::test]
    async fn rebase_reword_pause_edits_message_and_continues_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let output =
            start_interactive_rebase_ui(&repository, &rewrite_first_todo_action("reword"), "false");
        assert!(
            !output.status.success(),
            "a failing reword editor must leave the rebase paused"
        );
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(
            opened.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Reword)
        );
        assert!(opened.branch.detached);
        assert_eq!(
            opened
                .rebase_pause
                .as_ref()
                .and_then(|pause| pause.message.as_deref()),
            Some("feature 1")
        );
        let seeded = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(seeded, "feature 1");
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            opened
                .rebase_pause
                .as_ref()
                .and_then(|pause| pause.commit_oid.clone())
        );
        assert!(cx.debug_bounds("reword-message-input").is_some());
        assert!(cx.debug_bounds("rebase-pause-reword").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        let paused_head = repository.head_oid();

        click(cx, "reword-message-input");
        cx.simulate_keystrokes("end");
        for _ in 0.."feature 1".len() {
            cx.simulate_keystrokes("backspace");
        }
        let cleared = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(cleared, "");
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert_eq!(
            error.as_ref().map(|error| error.code.as_str()),
            Some("invalid_input"),
            "an empty reword message must fail local validation"
        );
        let view = view.expect("the reword pause remains after validation");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            view.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Reword)
        );
        assert_eq!(
            repository.head_oid(),
            paused_head,
            "empty-message validation must not touch Git"
        );
        assert!(cx.debug_bounds("reword-message-input").is_some());

        click(cx, "reword-message-input");
        cx.simulate_input("Reworded in app");
        let draft = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(draft, "Reworded in app");
        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let draft_after_refresh =
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(
            draft_after_refresh, "Reworded in app",
            "refreshing the same reword pause must preserve the message draft"
        );
        assert_eq!(
            app_state(&app, cx, |app| app
                .repository
                .as_ref()
                .and_then(|repository| repository.rebase_pause.as_ref())
                .map(|pause| pause.kind)),
            Some(RebasePauseKindView::Reword)
        );
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "reword message apply failed: {error:?}");
        let view = view.expect("repository after continuing a reword stop");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 3\nfeature 2\nReworded in app\nmain change"
        );
        let draft_after = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(
            draft_after, "",
            "a completed reword clears its editor draft"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            None
        );
    }

    #[gpui::test]
    async fn rebase_empty_mode_selector_and_stop_keep_flow_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_empty_ui_fixture();
        let main_oid = repository.git(&["rev-parse", "refs/heads/main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        assert_eq!(
            app_state(&app, cx, |app| app.rebase_empty_mode),
            RebaseEmptyMode::Drop
        );
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        let main_full_name = branches[main_index].full_name.clone();
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        assert_eq!(
            app_state(&app, cx, |app| app.selected_branch.clone()),
            Some(main_full_name.clone())
        );
        for selector in [
            "rebase-empty-mode-drop",
            "rebase-empty-mode-keep",
            "rebase-empty-mode-stop",
            "rebase-empty-mode-description",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
        }

        click(cx, "rebase-empty-mode-keep");
        assert_eq!(
            app_state(&app, cx, |app| app.rebase_empty_mode),
            RebaseEmptyMode::Keep
        );
        click(cx, "rebase-branch-button");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_operation_start.clone()),
            Some(PendingOperationStart::Rebase {
                branch_full_name: main_full_name.clone(),
                empty_mode: RebaseEmptyMode::Keep,
            })
        );
        click(cx, "cancel-start-operation");
        assert_eq!(
            app_state(&app, cx, |app| {
                (app.pending_operation_start.clone(), app.rebase_empty_mode)
            }),
            (None, RebaseEmptyMode::Keep),
            "cancelling keeps the selected empty-commit mode"
        );

        click(cx, "rebase-empty-mode-stop");
        assert_eq!(
            app_state(&app, cx, |app| app.rebase_empty_mode),
            RebaseEmptyMode::Stop
        );
        click(cx, "rebase-branch-button");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_operation_start.clone()),
            Some(PendingOperationStart::Rebase {
                branch_full_name: main_full_name,
                empty_mode: RebaseEmptyMode::Stop,
            })
        );
        click(cx, "confirm-start-operation");
        assert_idle(&app, cx);
        let after_start = app_state(&app, cx, |app| {
            (
                app.error.as_ref().map(|error| error.code.clone()),
                app.repository.clone(),
            )
        });
        assert_eq!(
            after_start.0.as_deref(),
            Some("git_command_failed"),
            "Stop mode returns Git's non-zero exit after leaving a clean paused rebase"
        );
        let paused = after_start.1.expect("paused repository after Stop mode");
        assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            paused.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::EmptyCommit)
        );
        assert!(paused.files.is_empty());
        assert!(paused.branch.detached);
        assert_eq!(
            repository.git(&["rev-parse", "HEAD"]),
            main_oid,
            "Stop mode must not commit the empty pick before the user chooses"
        );
        assert!(cx.debug_bounds("rebase-pause-empty-commit").is_some());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_some());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_some());

        click(cx, "keep-empty-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "Keep empty & continue failed: {error:?}");
        let view = view.expect("repository after keeping the empty commit");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(
            repository.git(&["log", "--format=%s"]),
            "feature later\nfeature same change\nmain same change\nbase"
        );
        assert_eq!(
            repository.git(&["rev-parse", "HEAD~1^{tree}"]),
            repository.git(&["rev-parse", "HEAD~2^{tree}"]),
            "the explicitly kept commit has no tree change"
        );
    }

    #[gpui::test]
    async fn staging_and_unstaging_single_hunks_via_gpui(cx: &mut TestAppContext) {
        let repository = hunk_stage_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        let files = app_state(&app, cx, |app| {
            app.repository
                .as_ref()
                .map(|repository| repository.files.clone())
                .unwrap_or_default()
        });
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "notes.txt");
        assert_eq!(files[0].kind, FileChangeKindView::Modified);
        assert!(files[0].unstaged && !files[0].staged);

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let (diff, diff_staged) = app_state(&app, cx, |app| (app.diff.clone(), app.diff_staged));
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("unstaged diff");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 2);
        assert!(cx.debug_bounds("stage-hunk-0").is_some());
        assert!(cx.debug_bounds("stage-hunk-1").is_some());
        assert!(cx.debug_bounds("unstage-hunk-0").is_none());
        assert!(cx.debug_bounds("hunk-header-0").is_some());

        click(cx, "stage-hunk-0");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(error.is_none(), "first hunk stage failed: {error:?}");
        let view = view.expect("repository after first hunk stage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("modified file after hunk stage");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("remaining unstaged diff");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 1);
        assert!(cx.debug_bounds("stage-hunk-0").is_some());
        assert!(cx.debug_bounds("stage-hunk-1").is_none());
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        assert!(cached.contains("+line 2 changed"));
        assert!(!cached.contains("+line 18 changed"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        assert!(unstaged.contains("+line 18 changed"));
        assert!(!unstaged.contains("+line 2 changed"));

        click(cx, "stage-hunk-0");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(error.is_none(), "second hunk stage failed: {error:?}");
        let view = view.expect("repository after both hunks staged");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("fully staged file");
        assert!(file.staged && !file.unstaged);
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("staged diff");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 2);
        assert!(cx.debug_bounds("unstage-hunk-0").is_some());
        assert!(cx.debug_bounds("unstage-hunk-1").is_some());
        assert!(cx.debug_bounds("stage-hunk-0").is_none());
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "M  notes.txt"
        );

        click(cx, "unstage-hunk-0");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(error.is_none(), "hunk unstage failed: {error:?}");
        let view = view.expect("repository after hunk unstage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("partially staged file");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("remaining staged diff");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 1);
        assert!(cx.debug_bounds("unstage-hunk-0").is_some());
        assert!(cx.debug_bounds("unstage-hunk-1").is_none());
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        assert!(cached.contains("+line 18 changed"));
        assert!(!cached.contains("+line 2 changed"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        assert!(unstaged.contains("+line 2 changed"));
        assert!(!unstaged.contains("+line 18 changed"));

        click(cx, "unstage-hunk-0");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(error.is_none(), "final hunk unstage failed: {error:?}");
        let view = view.expect("repository after last hunk unstaged");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("unstaged-only file");
        assert!(!file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("unstaged diff after last unstage");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 2);
        assert!(cx.debug_bounds("stage-hunk-0").is_some());
        assert!(cx.debug_bounds("unstage-hunk-0").is_none());
        assert!(
            repository
                .git(&["diff", "--cached", "--unified=0", "--", "notes.txt"])
                .is_empty()
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "M notes.txt"
        );
        let worktree =
            fs::read_to_string(repository.path().join("notes.txt")).expect("read final worktree");
        assert!(worktree.contains("line 2 changed"));
        assert!(worktree.contains("line 18 changed"));
    }

    #[gpui::test]
    async fn selecting_multiple_hunks_stages_and_unstages_batches_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = hunk_batch_ui_fixture();
        let worktree_before = fs::read_to_string(repository.path().join("notes.txt"))
            .expect("read original worktree");
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let (diff, diff_staged) = app_state(&app, cx, |app| (app.diff.clone(), app.diff_staged));
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("unstaged three-hunk diff");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 3);
        assert!(cx.debug_bounds("select-hunk-0").is_some());
        assert!(cx.debug_bounds("select-hunk-1").is_some());
        assert!(cx.debug_bounds("select-hunk-2").is_some());
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());
        assert!(
            app_state(&app, cx, |app| app.selected_hunks.is_empty()),
            "a freshly loaded diff starts with no selected hunks"
        );

        click(cx, "select-hunk-1");
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_hunks
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![1]
        );
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_some());
        click(cx, "select-hunk-1");
        assert!(app_state(&app, cx, |app| app.selected_hunks.is_empty()));
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());

        click(cx, "select-hunk-0");
        assert!(cx.debug_bounds("clear-hunk-selection-button").is_some());
        click(cx, "clear-hunk-selection-button");
        assert!(app_state(&app, cx, |app| app.selected_hunks.is_empty()));
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());

        click(cx, "select-hunk-0");
        scroll_into_view(cx, leaked_selector("select-hunk", 2), "diff-scroll");
        click(cx, leaked_selector("select-hunk", 2));
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_hunks
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![0, 2]
        );
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_some());
        click(cx, "stage-selected-hunks-button");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged, selected) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_hunks.iter().copied().collect::<Vec<_>>(),
            )
        });
        assert!(error.is_none(), "batch stage failed: {error:?}");
        let view = view.expect("repository after batch stage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("partially staged file after batch");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("remaining unstaged diff");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 1);
        assert!(selected.is_empty());
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        assert!(cached.contains("+line 2 changed"));
        assert!(cached.contains("+line 28 changed"));
        assert!(!cached.contains("+line 15 changed"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        assert!(unstaged.contains("+line 15 changed"));
        assert!(!unstaged.contains("+line 2 changed"));
        assert!(!unstaged.contains("+line 28 changed"));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );

        click(cx, "select-hunk-0");
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_hunks
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![0]
        );
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_some());
        click(cx, "diff-mode-staged");
        assert_idle(&app, cx);
        let (selected, diff_staged, diff) = app_state(&app, cx, |app| {
            (
                app.selected_hunks.clone(),
                app.diff_staged,
                app.diff.clone(),
            )
        });
        assert!(
            selected.is_empty(),
            "switching the diff side clears the hunk selection"
        );
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("staged two-hunk diff after side switch");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 2);
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_none());
        click(cx, "diff-mode-unstaged");
        assert_idle(&app, cx);

        scroll_into_view(cx, "stage-hunk-0", "diff-scroll");
        click(cx, "stage-hunk-0");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
            )
        });
        assert!(error.is_none(), "stage remaining hunk failed: {error:?}");
        let view = view.expect("repository after staging all hunks");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("fully staged file");
        assert!(file.staged && !file.unstaged);
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("staged three-hunk diff");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 3);

        click(cx, "select-hunk-0");
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_hunks
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![0]
        );
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_some());
        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let (error, selected, diff_staged, diff) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.selected_hunks.clone(),
                app.diff_staged,
                app.diff.clone(),
            )
        });
        assert!(
            error.is_none(),
            "refresh after selecting hunks failed: {error:?}"
        );
        assert!(
            selected.is_empty(),
            "refreshing the selected diff clears the hunk selection"
        );
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("staged diff after refresh");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 3);
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_none());

        click(cx, "select-hunk-0");
        scroll_into_view(cx, leaked_selector("select-hunk", 2), "diff-scroll");
        click(cx, leaked_selector("select-hunk", 2));
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_some());
        click(cx, "unstage-selected-hunks-button");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged, selected) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_hunks.iter().copied().collect::<Vec<_>>(),
            )
        });
        assert!(error.is_none(), "batch unstage failed: {error:?}");
        let view = view.expect("repository after batch unstage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("partially staged file after unstage batch");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(true));
        let diff = diff.expect("remaining staged diff");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 1);
        assert!(selected.is_empty());
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_none());
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        assert!(cached.contains("+line 15 changed"));
        assert!(!cached.contains("+line 2 changed"));
        assert!(!cached.contains("+line 28 changed"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        assert!(unstaged.contains("+line 2 changed"));
        assert!(unstaged.contains("+line 28 changed"));
        assert!(!unstaged.contains("+line 15 changed"));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("notes.txt"))
                .expect("read worktree after batch unstage"),
            worktree_before,
            "multi-hunk UI actions must not modify the worktree"
        );
    }

    #[gpui::test]
    async fn selecting_diff_lines_stages_and_unstages_batches_via_gpui(cx: &mut TestAppContext) {
        let repository = hunk_batch_ui_fixture();
        let worktree_before = fs::read_to_string(repository.path().join("notes.txt"))
            .expect("read original worktree");
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));

        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let (diff, diff_staged) = app_state(&app, cx, |app| (app.diff.clone(), app.diff_staged));
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("unstaged three-hunk diff");
        assert_eq!(diff.hunks.len(), 3);
        let add_line2 = diff_line_selection(&diff, DiffLineKindView::Addition, "line 2 changed");
        let add_line15 = diff_line_selection(&diff, DiffLineKindView::Addition, "line 15 changed");
        let add_line28 = diff_line_selection(&diff, DiffLineKindView::Addition, "line 28 changed");
        let delete_line2 = diff_line_selection(&diff, DiffLineKindView::Deletion, "line 2");
        let context_line = diff_line_selection(&diff, DiffLineKindView::Context, "line 1");
        assert!(cx.debug_bounds(line_selector(add_line2)).is_some());
        assert!(cx.debug_bounds(line_selector(delete_line2)).is_some());
        assert!(
            cx.debug_bounds(line_selector(context_line)).is_none(),
            "context lines must not get selection controls"
        );
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());
        assert!(app_state(&app, cx, |app| {
            app.selected_lines.is_empty() && app.selected_hunks.is_empty()
        }));

        click(cx, line_selector(add_line2));
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![add_line2]
        );
        assert!(app_state(&app, cx, |app| app.selected_hunks.is_empty()));
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());
        assert!(cx.debug_bounds("clear-line-selection-button").is_some());
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_none());

        scroll_into_view(cx, leaked_selector("select-hunk", 1), "diff-scroll");
        click(cx, leaked_selector("select-hunk", 1));
        let (lines, hunks) = app_state(&app, cx, |app| {
            (app.selected_lines.clone(), app.selected_hunks.clone())
        });
        assert!(
            lines.is_empty(),
            "choosing a whole hunk replaces any line-level selection"
        );
        assert_eq!(hunks.into_iter().collect::<Vec<_>>(), vec![1]);
        assert!(cx.debug_bounds("stage-selected-hunks-button").is_some());
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());

        scroll_into_view(cx, line_selector(add_line15), "diff-scroll");
        click(cx, line_selector(add_line15));
        let (lines, hunks) = app_state(&app, cx, |app| {
            (app.selected_lines.clone(), app.selected_hunks.clone())
        });
        assert_eq!(lines.into_iter().collect::<Vec<_>>(), vec![add_line15]);
        assert!(
            hunks.is_empty(),
            "choosing a line replaces any whole-hunk selection"
        );
        click(cx, line_selector(add_line15));
        assert!(app_state(&app, cx, |app| app.selected_lines.is_empty()));
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());

        click(cx, line_selector(add_line15));
        assert!(cx.debug_bounds("clear-line-selection-button").is_some());
        click(cx, "clear-line-selection-button");
        assert!(app_state(&app, cx, |app| app.selected_lines.is_empty()));
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());

        click(cx, line_selector(add_line15));
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());
        click(cx, "refresh-repository");
        assert_idle(&app, cx);
        let (error, lines, hunks) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.selected_lines.clone(),
                app.selected_hunks.clone(),
            )
        });
        assert!(
            error.is_none(),
            "refresh after selecting lines failed: {error:?}"
        );
        assert!(
            lines.is_empty() && hunks.is_empty(),
            "refreshing the selected diff clears line and hunk selections"
        );
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());

        scroll_into_view(cx, line_selector(add_line2), "diff-scroll");
        click(cx, line_selector(add_line2));
        scroll_into_view(cx, line_selector(add_line28), "diff-scroll");
        click(cx, line_selector(add_line28));
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![add_line2, add_line28]
        );
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());
        click(cx, "stage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged, lines, hunks) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
                app.selected_hunks.clone(),
            )
        });
        assert!(error.is_none(), "line batch stage failed: {error:?}");
        let view = view.expect("repository after line batch stage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("partially staged file after line batch");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(false));
        assert!(lines.is_empty() && hunks.is_empty());
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());
        let diff = diff.expect("remaining unstaged diff");
        assert!(!diff.staged);
        assert_eq!(diff.hunks.len(), 3);
        let remaining_selections = change_line_selections(&diff);
        assert_eq!(remaining_selections.len(), 4);
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        let cached_lines: Vec<&str> = cached.lines().collect();
        assert!(cached_lines.contains(&"+line 2 changed"));
        assert!(cached_lines.contains(&"+line 28 changed"));
        assert!(!cached_lines.contains(&"-line 2"));
        assert!(!cached_lines.contains(&"+line 15 changed"));
        assert!(!cached_lines.contains(&"-line 28"));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("notes.txt"))
                .expect("read worktree after line batch stage"),
            worktree_before
        );

        scroll_into_view(cx, line_selector(remaining_selections[0]), "diff-scroll");
        click(cx, line_selector(remaining_selections[0]));
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![remaining_selections[0]]
        );
        click(cx, "diff-mode-staged");
        assert_idle(&app, cx);
        let (diff_staged, lines, hunks) = app_state(&app, cx, |app| {
            (
                app.diff_staged,
                app.selected_lines.clone(),
                app.selected_hunks.clone(),
            )
        });
        assert_eq!(diff_staged, Some(true));
        assert!(
            lines.is_empty() && hunks.is_empty(),
            "switching the diff side clears line and hunk selections"
        );
        click(cx, "diff-mode-unstaged");
        assert_idle(&app, cx);
        let (diff, diff_staged) = app_state(&app, cx, |app| (app.diff.clone(), app.diff_staged));
        assert_eq!(diff_staged, Some(false));
        let diff = diff.expect("unstaged diff after side switch");
        assert!(!diff.staged);
        let remaining_selections = change_line_selections(&diff);
        assert_eq!(remaining_selections.len(), 4);
        assert!(cx.debug_bounds("stage-selected-lines-button").is_none());

        for selection in &remaining_selections {
            scroll_into_view(cx, line_selector(*selection), "diff-scroll");
            click(cx, line_selector(*selection));
        }
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            remaining_selections
        );
        click(cx, "stage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged, lines) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
            )
        });
        assert!(error.is_none(), "stage remaining lines failed: {error:?}");
        let view = view.expect("repository after staging remaining lines");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("fully staged file after line selection");
        assert!(file.staged && !file.unstaged);
        assert_eq!(diff_staged, Some(true));
        assert!(lines.is_empty());
        let diff = diff.expect("fully staged diff");
        assert!(diff.staged);
        assert_eq!(diff.hunks.len(), 3);
        assert!(
            repository
                .git(&["diff", "--unified=0", "--", "notes.txt"])
                .is_empty()
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "M  notes.txt"
        );

        let unstage_addition =
            diff_line_selection(&diff, DiffLineKindView::Addition, "line 2 changed");
        let unstage_deletion = diff_line_selection(&diff, DiffLineKindView::Deletion, "line 15");
        scroll_into_view(cx, line_selector(unstage_addition), "diff-scroll");
        click(cx, line_selector(unstage_addition));
        scroll_into_view(cx, line_selector(unstage_deletion), "diff-scroll");
        click(cx, line_selector(unstage_deletion));
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![unstage_addition, unstage_deletion]
        );
        assert!(cx.debug_bounds("unstage-selected-lines-button").is_some());
        assert!(cx.debug_bounds("unstage-selected-hunks-button").is_none());
        click(cx, "unstage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, view, diff, diff_staged, lines, hunks) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
                app.selected_hunks.clone(),
            )
        });
        assert!(error.is_none(), "line batch unstage failed: {error:?}");
        let view = view.expect("repository after line batch unstage");
        let file = view
            .files
            .iter()
            .find(|file| file.path == "notes.txt")
            .expect("partially staged file after line batch unstage");
        assert!(file.staged && file.unstaged);
        assert_eq!(diff_staged, Some(true));
        assert!(lines.is_empty() && hunks.is_empty());
        let diff = diff.expect("remaining staged diff");
        assert!(diff.staged);
        assert!(cx.debug_bounds("unstage-selected-lines-button").is_none());
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        let cached_lines: Vec<&str> = cached.lines().collect();
        assert!(cached_lines.contains(&"-line 2"));
        assert!(cached_lines.contains(&"+line 15 changed"));
        assert!(cached_lines.contains(&"-line 28"));
        assert!(cached_lines.contains(&"+line 28 changed"));
        assert!(!cached_lines.contains(&"+line 2 changed"));
        assert!(!cached_lines.contains(&"-line 15"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        let unstaged_lines: Vec<&str> = unstaged.lines().collect();
        assert!(unstaged_lines.contains(&"+line 2 changed"));
        assert!(unstaged_lines.contains(&"-line 15"));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("notes.txt"))
                .expect("read worktree after line batch unstage"),
            worktree_before,
            "line-level UI actions must not modify the worktree"
        );
    }

    #[gpui::test]
    async fn diff_line_shift_click_selects_forward_and_reverse_ranges_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = hunk_batch_ui_fixture();
        let worktree_before = fs::read_to_string(repository.path().join("notes.txt"))
            .expect("read worktree before range selection");
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let diff = app_state(&app, cx, |app| app.diff.clone())
            .expect("unstaged three-hunk diff for range selection");
        let delete_line2 = diff_line_selection(&diff, DiffLineKindView::Deletion, "line 2");
        let add_line15 = diff_line_selection(&diff, DiffLineKindView::Addition, "line 15 changed");
        let add_line28 = diff_line_selection(&diff, DiffLineKindView::Addition, "line 28 changed");
        let changed = change_line_selections(&diff);
        assert_eq!(changed.len(), 6);
        let first = changed
            .iter()
            .position(|selection| *selection == delete_line2)
            .expect("first changed line in diff order");
        let anchor_at = changed
            .iter()
            .position(|selection| *selection == add_line15)
            .expect("middle anchor in diff order");
        let last = changed
            .iter()
            .position(|selection| *selection == add_line28)
            .expect("last changed line in diff order");
        assert!(first < anchor_at && anchor_at < last);
        let selected = |cx: &VisualTestContext| {
            app_state(&app, cx, |app| {
                app.selected_lines.iter().copied().collect::<Vec<_>>()
            })
        };

        scroll_into_view(cx, line_selector(add_line15), "diff-scroll");
        click(cx, line_selector(add_line15));
        assert_eq!(selected(cx), vec![add_line15]);
        assert_eq!(
            app_state(&app, cx, |app| app.line_selection_anchor),
            Some(add_line15)
        );

        scroll_into_view(cx, line_selector(add_line28), "diff-scroll");
        click_with_modifiers(cx, line_selector(add_line28), Modifiers::shift());
        assert_eq!(selected(cx), changed[anchor_at..=last].to_vec());
        assert_eq!(
            app_state(&app, cx, |app| app.line_selection_anchor),
            Some(add_line15),
            "Shift-click moves the endpoint but keeps the plain-click anchor"
        );
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());

        scroll_into_view(cx, line_selector(delete_line2), "diff-scroll");
        click_with_modifiers(cx, line_selector(delete_line2), Modifiers::shift());
        assert_eq!(selected(cx), changed[first..=anchor_at].to_vec());
        assert!(
            !selected(cx).contains(&add_line28),
            "moving the endpoint across the anchor replaces the previous range"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.line_selection_anchor),
            Some(add_line15)
        );

        click(cx, "clear-line-selection-button");
        assert!(selected(cx).is_empty());
        assert_eq!(app_state(&app, cx, |app| app.line_selection_anchor), None);
        scroll_into_view(cx, line_selector(delete_line2), "diff-scroll");
        click_with_modifiers(cx, line_selector(delete_line2), Modifiers::shift());
        assert_eq!(
            selected(cx),
            vec![delete_line2],
            "Shift-click without an anchor behaves like a plain click"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.line_selection_anchor),
            Some(delete_line2)
        );

        scroll_into_view(cx, line_selector(add_line15), "diff-scroll");
        click(cx, line_selector(add_line15));
        assert_eq!(selected(cx), vec![delete_line2, add_line15]);
        assert_eq!(
            app_state(&app, cx, |app| app.line_selection_anchor),
            Some(add_line15)
        );
        click_with_modifiers(cx, line_selector(add_line15), Modifiers::shift());
        assert_eq!(
            selected(cx),
            vec![add_line15],
            "a zero-length range replaces non-contiguous selections"
        );

        click(cx, "clear-line-selection-button");
        scroll_into_view(cx, line_selector(delete_line2), "diff-scroll");
        click(cx, line_selector(delete_line2));
        scroll_into_view(cx, line_selector(add_line15), "diff-scroll");
        click_with_modifiers(cx, line_selector(add_line15), Modifiers::shift());
        assert_eq!(selected(cx), changed[first..=anchor_at].to_vec());
        assert_eq!(selected(cx).len(), 4);
        assert!(
            cx.debug_bounds("diff-no-newline-boundary-warning")
                .is_none()
        );
        click(cx, "stage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, diff_staged, lines, anchor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
                app.line_selection_anchor,
            )
        });
        assert!(
            error.is_none(),
            "staging a shift-selected range failed: {error:?}"
        );
        assert_eq!(diff_staged, Some(false));
        assert!(lines.is_empty());
        assert_eq!(
            anchor, None,
            "a successful write reloads the diff and clears the range anchor"
        );
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "notes.txt"]);
        let cached_lines = cached.lines().collect::<Vec<_>>();
        assert!(cached_lines.contains(&"+line 2 changed"));
        assert!(cached_lines.contains(&"+line 15 changed"));
        assert!(!cached_lines.contains(&"+line 28 changed"));
        let unstaged = repository.git(&["diff", "--unified=0", "--", "notes.txt"]);
        let unstaged_lines = unstaged.lines().collect::<Vec<_>>();
        assert!(unstaged_lines.contains(&"+line 28 changed"));
        assert!(!unstaged_lines.contains(&"+line 15 changed"));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "MM notes.txt"
        );
        assert_eq!(
            fs::read_to_string(repository.path().join("notes.txt"))
                .expect("read worktree after range stage"),
            worktree_before,
            "a shift-selected range must not modify the worktree"
        );
    }

    #[gpui::test]
    async fn diff_line_keyboard_arrows_and_select_all_via_gpui(cx: &mut TestAppContext) {
        let repository = keyboard_hunk_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let diff = app_state(&app, cx, |app| app.diff.clone())
            .expect("unstaged all-changed diff for keyboard selection");
        let changed = change_line_selections(&diff);
        assert!(
            changed.len() > 20,
            "the keyboard fixture must overflow the viewport"
        );
        let last_index = changed.len() - 1;
        let last = changed[last_index];
        let selected = |cx: &VisualTestContext| {
            app_state(&app, cx, |app| {
                app.selected_lines.iter().copied().collect::<Vec<_>>()
            })
        };
        let anchor = |cx: &VisualTestContext| app_state(&app, cx, |app| app.line_selection_anchor);
        let focus = |cx: &VisualTestContext| app_state(&app, cx, |app| app.line_selection_focus);
        let row_is_visible = |cx: &mut VisualTestContext, selection: DiffLineSelection| {
            let viewport = cx.debug_bounds("diff-scroll").expect("diff viewport");
            let row = cx
                .debug_bounds(line_selector(selection))
                .expect("changed diff row");
            row.center().y >= viewport.origin.y
                && row.center().y <= viewport.origin.y + viewport.size.height
        };

        let viewport_before_wheel = cx.debug_bounds("diff-scroll").expect("diff viewport");
        cx.simulate_event(gpui::ScrollEvent {
            position: viewport_before_wheel.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-360.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(
            app_state(&app, cx, |app| app.diff_scroll_handle.offset().y) < px(0.),
            "mouse-wheel scrolling should still work with the tracked diff handle"
        );
        cx.simulate_event(gpui::ScrollEvent {
            position: viewport_before_wheel.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(3600.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(
            app_state(&app, cx, |app| app.diff_scroll_handle.offset().y),
            px(0.),
            "scrolling back up should reach the top before keyboard selection starts"
        );

        click(cx, line_selector(changed[0]));
        assert_eq!(selected(cx), vec![changed[0]]);
        assert_eq!(anchor(cx), Some(changed[0]));
        assert_eq!(focus(cx), Some(changed[0]));

        press_keys(cx, "down");
        assert_eq!(selected(cx), vec![changed[1]]);
        assert_eq!(anchor(cx), Some(changed[1]));
        assert_eq!(focus(cx), Some(changed[1]));
        press_keys(cx, "up");
        assert_eq!(selected(cx), vec![changed[0]]);
        press_keys(cx, "up");
        assert_eq!(
            selected(cx),
            vec![changed[0]],
            "Up clamps at the first changed line"
        );
        assert_eq!(focus(cx), Some(changed[0]));

        press_keys(cx, "shift-down");
        assert_eq!(selected(cx), changed[..=1].to_vec());
        assert_eq!(anchor(cx), Some(changed[0]));
        assert_eq!(focus(cx), Some(changed[1]));
        press_keys(cx, "shift-down");
        assert_eq!(selected(cx), changed[..=2].to_vec());
        assert_eq!(focus(cx), Some(changed[2]));
        press_keys(cx, "shift-up");
        assert_eq!(selected(cx), changed[..=1].to_vec());
        assert_eq!(focus(cx), Some(changed[1]));
        assert_eq!(
            anchor(cx),
            Some(changed[0]),
            "Shift navigation keeps the anchor"
        );

        press_keys(cx, "down");
        assert_eq!(selected(cx), vec![changed[2]]);
        assert_eq!(anchor(cx), Some(changed[2]));
        assert_eq!(focus(cx), Some(changed[2]));
        press_keys(cx, "shift-up");
        assert_eq!(selected(cx), changed[1..=2].to_vec());
        assert_eq!(anchor(cx), Some(changed[2]));
        assert_eq!(focus(cx), Some(changed[1]));

        let viewport_for_scroll_check = cx.debug_bounds("diff-scroll").expect("diff viewport");
        let first_row_for_scroll_check = cx
            .debug_bounds(line_selector(changed[0]))
            .expect("first changed row");
        let last_row_for_scroll_check = cx
            .debug_bounds(line_selector(last))
            .expect("last changed row");
        assert!(
            !row_is_visible(cx, last),
            "the keyboard fixture must put the last changed line below the viewport; viewport={viewport_for_scroll_check:?} first={first_row_for_scroll_check:?} last={last_row_for_scroll_check:?}"
        );
        press_keys(cx, "ctrl-a");
        assert_eq!(selected(cx), changed);
        assert_eq!(anchor(cx), Some(changed[0]));
        assert_eq!(focus(cx), Some(last));
        assert!(app_state(&app, cx, |app| app.selected_hunks.is_empty()));
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());
        assert!(
            row_is_visible(cx, last),
            "Ctrl+A should scroll the last changed line into view"
        );
        let offset_after_select_all = app_state(&app, cx, |app| app.diff_scroll_handle.offset().y);
        assert!(
            offset_after_select_all < px(0.),
            "the multi-hunk diff should have scrolled to the last line, offset was {offset_after_select_all:?}"
        );

        press_keys(cx, "shift-up");
        assert_eq!(selected(cx), changed[..last_index].to_vec());
        assert_eq!(focus(cx), Some(changed[last_index - 1]));
        assert_eq!(anchor(cx), Some(changed[0]));
        press_keys(cx, "shift-down");
        assert_eq!(selected(cx), changed);
        assert_eq!(focus(cx), Some(last));

        click(cx, "clear-line-selection-button");
        assert!(selected(cx).is_empty());
        assert_eq!(anchor(cx), None);
        assert_eq!(focus(cx), None);
        press_keys(cx, "down");
        assert_eq!(
            selected(cx),
            vec![changed[0]],
            "Down without an anchor selects the first changed line"
        );
        assert_eq!(anchor(cx), Some(changed[0]));
        assert_eq!(focus(cx), Some(changed[0]));
        assert!(
            row_is_visible(cx, changed[0]),
            "keyboard selection should scroll the first line back into view"
        );

        click(cx, "clear-line-selection-button");
        scroll_into_view(cx, line_selector(changed[2]), "diff-scroll");
        click(cx, line_selector(changed[2]));
        scroll_into_view(cx, line_selector(changed[4]), "diff-scroll");
        click_with_modifiers(cx, line_selector(changed[4]), Modifiers::shift());
        assert_eq!(selected(cx), changed[2..=4].to_vec());
        assert_eq!(anchor(cx), Some(changed[2]));
        assert_eq!(focus(cx), Some(changed[4]));
        press_keys(cx, "shift-up");
        assert_eq!(selected(cx), changed[2..=3].to_vec());
        assert_eq!(focus(cx), Some(changed[3]));
        press_keys(cx, "shift-down");
        assert_eq!(selected(cx), changed[2..=4].to_vec());
        assert_eq!(focus(cx), Some(changed[4]));
        assert!(
            repository
                .git(&["diff", "--cached", "--", "notes.txt"])
                .is_empty(),
            "keyboard selection alone must not modify the index"
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "M notes.txt",
            "the file must remain only unstaged after keyboard-only selection"
        );
        click(cx, "repository-path-input");
        press_keys(cx, "down");
        assert_eq!(
            selected(cx),
            changed[2..=4].to_vec(),
            "diff arrow bindings must not fire while a text input has focus"
        );
    }

    #[gpui::test]
    async fn tab_and_shift_tab_traverse_focusable_controls_via_gpui(cx: &mut TestAppContext) {
        let repository = hunk_batch_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let path_before = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        let changed = {
            let diff = app_state(&app, cx, |app| app.diff.clone()).expect("selected file diff");
            change_line_selections(&diff)
        };
        assert_eq!(changed.len(), 6);
        let diff_focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                app.read_with(cx, |app, _| app.diff_keyboard_focus.is_focused(window))
            })
        };

        // Clicking the tracked file row focuses it. Move explicitly back to the
        // path input so the traversal starts from the top of the window.
        assert_focused_label(cx, "File: notes.txt");
        click(cx, "repository-path-input");
        cx.run_until_parked();
        assert_focused_label(cx, "Repository path");

        press_keys(cx, "tab");
        assert_focused_label(cx, "Open repository");
        press_keys(cx, "tab");
        assert_focused_label(cx, "Refresh repository");
        press_keys(cx, "tab");
        assert_focused_label(cx, "Browse for repository folder");
        press_keys(cx, "tab");
        assert_focused_label(cx, "New branch name");
        cx.simulate_input("b");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.branch_name_value.read(cx).clone()),
            "b",
            "Tab should land on the branch-name input after the primary buttons"
        );

        // Walk the visible order through the action buttons, rows, diff mode,
        // hunk controls and into the diff itself.
        tab_until(cx, "Diff for notes.txt");
        assert!(diff_focused(cx), "Tab should focus the diff scroll area");
        press_keys(cx, "down");
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_lines
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![changed[0]],
            "the diff keyboard bindings should work immediately after tabbing into the diff"
        );

        // The focusable diff container comes before its tabbable hunk
        // controls. The selection bar that appears once a line is selected
        // sits before the container in the visible order.
        for expected in [
            "Select hunk 1",
            "Stage hunk 1",
            "Select hunk 2",
            "Stage hunk 2",
            "Select hunk 3",
            "Stage hunk 3",
        ] {
            press_keys(cx, "tab");
            assert_focused_label(cx, expected);
        }
        press_keys(cx, "tab");
        assert_focused_label(cx, "Commit message");
        cx.simulate_input("m");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            "m",
            "Tab from the hunk controls should focus the commit-message input"
        );

        press_keys(cx, "tab");
        assert_focused_label(cx, "Amend last commit");
        press_keys(cx, "tab");
        assert_focused_label(cx, "Commit staged changes");
        press_keys(cx, "tab");
        assert_focused_label(cx, "English");
        press_keys(cx, "tab");
        assert_focused_label(cx, "简体中文");
        press_keys(cx, "tab");
        assert_focused_label(cx, "日本語");
        press_keys(cx, "tab");
        assert_focused_label(cx, "한국어");
        press_keys(cx, "tab");
        assert_focused_label(cx, "Choose repository");
        press_keys(cx, "tab");
        assert_focused_label(cx, "Repository path");
        cx.simulate_input("x");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.path_value.read(cx).clone()),
            format!("{path_before}x"),
            "Tab from the commit button should wrap through the language buttons and repository switcher to the path input"
        );

        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Choose repository");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "한국어");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "日本語");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "简体中文");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "English");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Commit staged changes");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Amend last commit");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Commit message");
        cx.simulate_input("n");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.message_value.read(cx).clone()),
            "mn",
            "Shift+Tab should wrap from the path input to the commit-message input"
        );

        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Stage hunk 3");
        for expected in [
            "Select hunk 3",
            "Stage hunk 2",
            "Select hunk 2",
            "Stage hunk 1",
            "Select hunk 1",
        ] {
            press_keys(cx, "shift-tab");
            assert_focused_label(cx, expected);
        }
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Diff for notes.txt");
        assert!(
            diff_focused(cx),
            "Shift+Tab should return to the diff scroll area"
        );
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Stage selected lines (1)");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Clear selection");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Unstaged diff");
        shift_tab_until(cx, "New branch name");
        cx.simulate_input("c");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.branch_name_value.read(cx).clone()),
            "bc",
            "Shift+Tab should return to the branch-name input"
        );
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Browse for repository folder");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Refresh repository");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Open repository");
        press_keys(cx, "shift-tab");
        assert_focused_label(cx, "Repository path");
        cx.simulate_input("y");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.path_value.read(cx).clone()),
            format!("{path_before}xy"),
            "Shift+Tab from the branch-name input should walk back through the buttons to the path input"
        );
    }

    #[gpui::test]
    async fn diff_accessibility_tree_exposes_focus_metadata_and_active_line_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = hunk_batch_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let addition = {
            let diff = app_state(&app, cx, |app| app.diff.clone()).expect("selected file diff");
            diff_line_selection(&diff, DiffLineKindView::Addition, "line 2 changed")
        };
        let addition_label = "Added line: line 2 changed";

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Repository path")["aria"]["role"],
            "TextInput"
        );
        assert_eq!(
            accessibility_node(nodes, "New branch name")["aria"]["role"],
            "TextInput"
        );
        assert_eq!(
            accessibility_node(nodes, "Commit message")["aria"]["role"],
            "MultilineTextInput"
        );
        let diff_node = accessibility_node(nodes, "Diff for notes.txt");
        assert_eq!(diff_node["aria"]["role"], "Group");
        let description = diff_node["aria"]["description"]
            .as_str()
            .expect("diff accessibility description");
        assert!(description.contains("Tab or Shift plus Tab"));
        assert!(description.contains("Use Up and Down"));
        let changed_line_checkboxes = nodes
            .values()
            .filter(|node| {
                node["aria"]["role"] == "CheckBox"
                    && node["aria"]["label"].as_str().is_some_and(|label| {
                        label.starts_with("Added line: ") || label.starts_with("Removed line: ")
                    })
            })
            .count();
        assert_eq!(
            changed_line_checkboxes, 6,
            "every changed line should expose a CheckBox accessibility node"
        );
        let addition_node = accessibility_node(nodes, addition_label);
        assert_eq!(addition_node["aria"]["role"], "CheckBox");
        assert_eq!(addition_node["aria"]["toggled"], "False");
        assert!(
            tree["active_descendant_focus"].is_null(),
            "no changed line should be the active descendant before selection"
        );

        click(cx, line_selector(addition));
        cx.run_until_parked();
        let tree_after = accessibility_tree(cx);
        let nodes_after = tree_after["nodes"]
            .as_object()
            .expect("accessibility nodes");
        let (addition_id, addition_node) = nodes_after
            .iter()
            .find(|(_, node)| node["aria"]["label"].as_str() == Some(addition_label))
            .expect("selected addition accessibility node");
        assert_eq!(addition_node["aria"]["toggled"], "True");
        assert_eq!(
            tree_after["active_descendant_focus"].as_str(),
            Some(addition_id.as_str()),
            "the selected diff line should be reported as the active descendant"
        );
        let diff_after = nodes_after
            .iter()
            .find(|(_, node)| node["aria"]["label"].as_str() == Some("Diff for notes.txt"))
            .expect("diff accessibility node after selection");
        assert_eq!(
            tree_after["gpui_focus"].as_str(),
            Some(diff_after.0.as_str()),
            "the diff group should hold the real keyboard focus"
        );
        let description_after = diff_after.1["aria"]["description"]
            .as_str()
            .expect("diff accessibility description after selection");
        assert!(description_after.contains("Selected changed lines: 1."));
    }

    #[gpui::test]
    async fn diff_line_no_newline_boundary_warns_and_blocks_batch_until_paired_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = no_newline_boundary_ui_fixture();
        let original_worktree = fs::read(repository.path().join("boundary.txt"))
            .expect("read original boundary worktree");
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let diff =
            app_state(&app, cx, |app| app.diff.clone()).expect("unstaged no-newline boundary diff");
        assert!(!diff.staged);
        assert!(
            diff.hunks[0]
                .lines
                .iter()
                .any(|line| line.kind == DiffLineKindView::Note),
            "the fixture must expose Git's no-newline note"
        );
        let addition = diff_line_selection(&diff, DiffLineKindView::Addition, "SECOND");
        let deletion = diff_line_selection(&diff, DiffLineKindView::Deletion, "second");

        scroll_into_view(cx, line_selector(addition), "diff-scroll");
        click(cx, line_selector(addition));
        assert_eq!(
            app_state(&app, cx, |app| {
                app.selected_lines.iter().copied().collect::<Vec<_>>()
            }),
            vec![addition]
        );
        assert!(
            cx.debug_bounds("diff-no-newline-boundary-warning")
                .is_some(),
            "selecting only the addition must warn before requesting the write"
        );
        assert!(cx.debug_bounds("stage-selected-lines-button").is_some());
        click(cx, "stage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, lines, anchor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.selected_lines.clone(),
                app.line_selection_anchor,
            )
        });
        assert_eq!(
            error.as_ref().map(|error| error.code.as_str()),
            Some("invalid_input"),
            "the unpaired boundary range must be rejected locally"
        );
        assert_eq!(lines.into_iter().collect::<Vec<_>>(), vec![addition]);
        assert_eq!(anchor, Some(addition));
        assert!(
            repository
                .git(&["diff", "--cached", "--", "boundary.txt"])
                .is_empty()
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "boundary.txt"]),
            "M boundary.txt",
            "GitFixture::git trims porcelain's leading status column space"
        );
        assert_eq!(
            fs::read(repository.path().join("boundary.txt"))
                .expect("read worktree after blocked stage"),
            original_worktree
        );

        scroll_into_view(cx, line_selector(deletion), "diff-scroll");
        click(cx, line_selector(deletion));
        assert!(
            cx.debug_bounds("diff-no-newline-boundary-warning")
                .is_none(),
            "including the paired deletion clears the boundary warning"
        );
        click(cx, "stage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, diff, diff_staged, lines, anchor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.diff.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
                app.line_selection_anchor,
            )
        });
        assert!(
            error.is_none(),
            "staging the paired no-newline changes failed: {error:?}"
        );
        assert_eq!(diff_staged, Some(true));
        assert!(lines.is_empty());
        assert_eq!(anchor, None);
        let cached = repository.git(&["diff", "--cached", "--unified=0", "--", "boundary.txt"]);
        let cached_lines = cached.lines().collect::<Vec<_>>();
        assert!(cached_lines.contains(&"-second"));
        assert!(cached_lines.contains(&"+SECOND"));
        assert_eq!(
            fs::read(repository.path().join("boundary.txt"))
                .expect("read worktree after paired stage"),
            original_worktree
        );

        let diff = diff.expect("staged no-newline boundary diff");
        assert!(diff.staged);
        assert!(
            diff.hunks[0]
                .lines
                .iter()
                .any(|line| line.kind == DiffLineKindView::Note)
        );
        let staged_deletion = diff_line_selection(&diff, DiffLineKindView::Deletion, "second");
        let staged_addition = diff_line_selection(&diff, DiffLineKindView::Addition, "SECOND");
        scroll_into_view(cx, line_selector(staged_deletion), "diff-scroll");
        click(cx, line_selector(staged_deletion));
        assert!(
            cx.debug_bounds("diff-no-newline-boundary-warning")
                .is_some(),
            "the staged-side selection must warn for the mirrored boundary"
        );
        assert!(cx.debug_bounds("unstage-selected-lines-button").is_some());
        click(cx, "unstage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, lines, anchor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.selected_lines.clone(),
                app.line_selection_anchor,
            )
        });
        assert_eq!(
            error.as_ref().map(|error| error.code.as_str()),
            Some("invalid_input"),
            "the staged deletion range must be rejected locally until paired"
        );
        assert_eq!(lines.into_iter().collect::<Vec<_>>(), vec![staged_deletion]);
        assert_eq!(anchor, Some(staged_deletion));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "boundary.txt"]),
            "M  boundary.txt"
        );
        assert_eq!(
            repository.git(&["diff", "--cached", "--unified=0", "--", "boundary.txt"]),
            cached
        );

        scroll_into_view(cx, line_selector(staged_addition), "diff-scroll");
        click(cx, line_selector(staged_addition));
        assert!(
            cx.debug_bounds("diff-no-newline-boundary-warning")
                .is_none(),
            "including the paired staged addition clears the boundary warning"
        );
        click(cx, "unstage-selected-lines-button");
        assert_idle(&app, cx);
        let (error, diff_staged, lines, anchor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.diff_staged,
                app.selected_lines.clone(),
                app.line_selection_anchor,
            )
        });
        assert!(
            error.is_none(),
            "unstaging the paired no-newline changes failed: {error:?}"
        );
        assert_eq!(diff_staged, Some(false));
        assert!(lines.is_empty());
        assert_eq!(anchor, None);
        assert!(
            repository
                .git(&["diff", "--cached", "--", "boundary.txt"])
                .is_empty()
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "boundary.txt"]),
            "M boundary.txt"
        );
        assert_eq!(
            fs::read(repository.path().join("boundary.txt"))
                .expect("read worktree after paired unstage"),
            original_worktree
        );
    }

    #[gpui::test]
    async fn rebase_todo_editor_reorders_cycles_and_starts_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let initial_head = repository.head_oid();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        let main_full_name = branches[main_index].full_name.clone();
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        let (error, editor, revision) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.rebase_todo_editor.clone(),
                app.repository
                    .as_ref()
                    .map(|repository| repository.revision),
            )
        });
        assert!(error.is_none(), "todo plan load failed: {error:?}");
        assert_eq!(revision, Some(opened.revision));
        let editor = editor.expect("todo editor after loading the plan");
        assert_eq!(editor.target_name, "main");
        assert_eq!(editor.target_full_name, main_full_name);
        assert_eq!(
            editor
                .rows
                .iter()
                .map(|row| row.subject.as_str())
                .collect::<Vec<_>>(),
            vec!["feature 1", "feature 2", "feature 3"]
        );
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        assert!(cx.debug_bounds("rebase-todo-editor").is_some());
        assert!(cx.debug_bounds("rebase-todo-row-0").is_some());
        assert!(cx.debug_bounds("rebase-todo-action-0").is_some());
        assert!(cx.debug_bounds("rebase-todo-start-button").is_some());
        assert!(cx.debug_bounds("rebase-branch-button").is_none());

        click(cx, "rebase-todo-cancel-button");
        let (error, editor) = app_state(&app, cx, |app| {
            (app.error.clone(), app.rebase_todo_editor.clone())
        });
        assert!(error.is_none());
        assert!(editor.is_none(), "Cancel closes the todo editor");
        assert_eq!(repository.head_oid(), initial_head);
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert!(cx.debug_bounds("rebase-todo-editor").is_none());

        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ],
            "reopening starts with fresh Pick instructions"
        );
        for expected in [
            RebaseTodoAction::Reword,
            RebaseTodoAction::Edit,
            RebaseTodoAction::Squash,
            RebaseTodoAction::Fixup,
            RebaseTodoAction::FixupWithMessage,
            RebaseTodoAction::Drop,
            RebaseTodoAction::PickAndBreak,
            RebaseTodoAction::PickAndExec,
            RebaseTodoAction::Pick,
        ] {
            click(cx, "rebase-todo-action-0");
            assert_eq!(rebase_todo_actions(&app, cx)[0], expected);
        }

        for _ in 0..4 {
            click(cx, "rebase-todo-action-0");
        }
        assert_eq!(rebase_todo_actions(&app, cx)[0], RebaseTodoAction::Fixup);
        click(cx, "rebase-todo-start-button");
        let (error, editor) = app_state(&app, cx, |app| {
            (app.error.clone(), app.rebase_todo_editor.clone())
        });
        assert_eq!(
            error.as_ref().map(|error| error.code.as_str()),
            Some("invalid_input"),
            "a leading Fixup is rejected locally"
        );
        assert!(editor.is_some(), "local validation keeps the editor open");
        assert_eq!(repository.head_oid(), initial_head);
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert!(cx.debug_bounds("rebase-todo-editor").is_some());

        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-up-1");
        assert_eq!(
            rebase_todo_subjects(&app, cx),
            vec!["feature 2", "feature 1", "feature 3"]
        );
        click(cx, "rebase-todo-down-0");
        assert_eq!(
            rebase_todo_subjects(&app, cx),
            vec!["feature 1", "feature 2", "feature 3"]
        );
        click(cx, "rebase-todo-up-1");
        assert_eq!(
            rebase_todo_subjects(&app, cx),
            vec!["feature 2", "feature 1", "feature 3"]
        );
        for _ in 0..4 {
            click(cx, "rebase-todo-action-2");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Fixup
            ]
        );
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor, selected_branch) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
                app.selected_branch.clone(),
            )
        });
        assert!(error.is_none(), "todo plan start failed: {error:?}");
        assert!(editor.is_none());
        assert_eq!(selected_branch, None);
        let view = view.expect("repository after todo plan");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(!view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 1\nfeature 2\nmain change\nbase",
            "feature 2 is replayed first, feature 1 second, and feature 3 is folded into feature 1"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        for index in 1..=3 {
            assert_eq!(
                repository.git(&["show", &format!("HEAD:feature-{index}.txt")]),
                format!("feature {index}")
            );
        }
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("rebase-todo-editor"), None);
        assert_eq!(cx.debug_bounds("operation-banner"), None);
    }

    #[gpui::test]
    async fn rebase_todo_editor_reword_and_edit_pauses_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        click(cx, "rebase-todo-action-0");
        click(cx, "rebase-todo-action-1");
        click(cx, "rebase-todo-action-1");
        click(cx, "rebase-todo-action-2");
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Reword,
                RebaseTodoAction::Edit,
                RebaseTodoAction::Reword
            ]
        );
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "starting a reword plan should open the reword pause without an error: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository paused at reword");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert!(view.branch.detached);
        assert!(view.files.is_empty());
        let pause = view.rebase_pause.as_ref().expect("reword pause detail");
        assert_eq!(pause.kind, RebasePauseKindView::Reword);
        assert_eq!(pause.subject.as_deref(), Some("feature 1"));
        assert_eq!(pause.message.as_deref(), Some("feature 1"));
        let seeded = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(seeded, "feature 1");
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("rebase-pause-reword").is_some());
        assert!(cx.debug_bounds("reword-message-input").is_some());
        assert!(cx.debug_bounds("rebase-todo-editor").is_none());

        click(cx, "reword-message-input");
        cx.simulate_keystrokes("end");
        for _ in 0.."feature 1".len() {
            cx.simulate_keystrokes("backspace");
        }
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            ""
        );
        click(cx, "reword-message-input");
        cx.simulate_input("First reword");
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            error.is_none(),
            "a todo-driven reword followed by edit should stop cleanly: {error:?}"
        );
        let view = view.expect("repository paused at edit");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            view.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Edit)
        );
        assert!(view.files.is_empty());
        assert!(view.branch.detached);
        assert!(cx.debug_bounds("rebase-pause-edit").is_some());
        assert!(cx.debug_bounds("reword-message-input").is_none());

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            error.is_none(),
            "continuing through edit should open the next reword pause without a Git error: {error:?}"
        );
        let view = view.expect("repository paused at the second reword");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        let pause = view.rebase_pause.as_ref().expect("second reword detail");
        assert_eq!(pause.kind, RebasePauseKindView::Reword);
        assert_eq!(pause.subject.as_deref(), Some("feature 3"));
        assert_eq!(pause.message.as_deref(), Some("feature 3"));
        let seeded = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(seeded, "feature 3");
        assert!(cx.debug_bounds("rebase-pause-reword").is_some());
        assert!(cx.debug_bounds("reword-message-input").is_some());

        click(cx, "reword-message-input");
        cx.simulate_keystrokes("end");
        for _ in 0.."feature 3".len() {
            cx.simulate_keystrokes("backspace");
        }
        click(cx, "reword-message-input");
        cx.simulate_input("Third reword");
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "final reword completion failed: {error:?}");
        let view = view.expect("repository after completing the todo-driven rebase");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(!view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "Third reword\nfeature 2\nFirst reword\nmain change"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "5");
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            ""
        );
    }

    #[gpui::test]
    async fn rebase_todo_editor_squash_merges_commits_and_edits_combined_message_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = rebase_stack_ui_fixture();
        let initial_head = repository.head_oid();
        let original_second_oid = repository.git(&["rev-parse", "HEAD~1"]);
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );

        for _ in 0..3 {
            click(cx, "rebase-todo-action-0");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Squash,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        click(cx, "rebase-todo-start-button");
        let (error, editor) = app_state(&app, cx, |app| {
            (app.error.clone(), app.rebase_todo_editor.clone())
        });
        let error = error.expect("leading Squash must be rejected locally");
        assert_eq!(error.code, "invalid_input");
        assert!(
            error.message.contains("Squash at position 1"),
            "unexpected validation message: {}",
            error.message
        );
        assert!(
            editor.is_some(),
            "local validation keeps the todo editor open"
        );
        assert_eq!(repository.head_oid(), initial_head);
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert!(cx.debug_bounds("rebase-todo-editor").is_some());

        for _ in 0..6 {
            click(cx, "rebase-todo-action-0");
        }
        for _ in 0..3 {
            click(cx, "rebase-todo-action-1");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Squash,
                RebaseTodoAction::Pick
            ]
        );
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "starting a Squash plan should pause without a Git error: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository paused at Squash");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert!(view.branch.detached);
        assert_eq!(
            view.files
                .iter()
                .map(|file| {
                    (
                        file.path.as_str(),
                        file.staged,
                        file.unstaged,
                        file.conflicted,
                    )
                })
                .collect::<Vec<_>>(),
            vec![("feature-2.txt", true, false, false)]
        );
        let pause = view.rebase_pause.as_ref().expect("Squash pause detail");
        assert_eq!(pause.kind, RebasePauseKindView::Squash);
        assert_eq!(pause.subject.as_deref(), Some("feature 1"));
        assert_eq!(
            pause.commit_oid.as_deref(),
            Some(original_second_oid.as_str())
        );
        let prepared = pause
            .message
            .as_deref()
            .expect("Squash pause carries Git's prepared combined message");
        assert!(prepared.starts_with("# This is a combination of 2 commits."));
        assert!(prepared.contains("feature 1"));
        assert!(prepared.contains("feature 2"));
        let seeded = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(seeded, prepared);
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            pause.commit_oid
        );
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("rebase-pause-squash").is_some());
        assert!(cx.debug_bounds("rebase-pause-reword").is_none());
        assert!(cx.debug_bounds("squash-message-input").is_some());
        assert!(cx.debug_bounds("reword-message-input").is_none());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        let paused_head = repository.head_oid();
        assert_eq!(
            repository.git(&["status", "--porcelain=v1"]),
            "A  feature-2.txt"
        );

        app.update(cx, |app, cx| {
            app.reword_message_value.update(cx, |value, cx| {
                value.clear();
                cx.notify();
            });
            cx.notify();
        });
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        let error = error.expect("an empty Squash message must be rejected locally");
        assert_eq!(error.code, "invalid_input");
        assert_eq!(error.message, "Squash message must not be empty");
        let view = view.expect("repository remains at the Squash pause");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            view.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Squash)
        );
        assert_eq!(
            repository.head_oid(),
            paused_head,
            "empty-message validation must not touch Git"
        );
        assert!(cx.debug_bounds("squash-message-input").is_some());

        click(cx, "squash-message-input");
        cx.simulate_input("Squashed feature one and two");
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            "Squashed feature one and two"
        );
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            error.is_none(),
            "applying the Squash message failed: {error:?}"
        );
        let view = view.expect("repository after completing the Squash rebase");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(!view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(cx.debug_bounds("squash-message-input"), None);
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 3\nSquashed feature one and two\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        for index in 1..=3 {
            assert_eq!(
                repository.git(&["show", &format!("HEAD:feature-{index}.txt")]),
                format!("feature {index}")
            );
        }
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            "",
            "completing the Squash rebase clears the shared message draft"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            None
        );
    }

    #[gpui::test]
    async fn rebase_todo_editor_break_pauses_after_selected_commit_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = rebase_stack_ui_fixture();
        let initial_head = repository.head_oid();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        for _ in 0..7 {
            click(cx, "rebase-todo-action-1");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::PickAndBreak,
                RebaseTodoAction::Pick
            ]
        );
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "starting a todo plan with Break should pause without a Git error: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository paused after the todo Break");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert!(view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(
            view.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::Break)
        );
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("rebase-pause-break").is_some());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("reword-message-input").is_none());
        assert!(cx.debug_bounds("squash-message-input").is_none());
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 2\nfeature 1\nmain change\nbase",
            "the selected commit is replayed before the break stops"
        );
        assert_eq!(
            repository.git(&["rev-list", "--count", "HEAD"]),
            "4",
            "the instruction after Break must not run before Continue"
        );
        assert_eq!(repository.git(&["branch", "--show-current"]), "");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_ne!(repository.head_oid(), initial_head);

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "continuing the Break failed: {error:?}");
        let view = view.expect("repository after continuing the todo Break");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(!view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            repository.git(&["log", "-5", "--format=%s"]),
            "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "5");
        for index in 1..=3 {
            assert_eq!(
                repository.git(&["show", &format!("HEAD:feature-{index}.txt")]),
                format!("feature {index}")
            );
        }
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
    }

    #[gpui::test]
    async fn rebase_todo_editor_fixup_with_message_edits_its_message_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = rebase_stack_ui_fixture();
        let initial_head = repository.head_oid();
        let original_second_oid = repository.git(&["rev-parse", "HEAD~1"]);
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        for _ in 0..5 {
            click(cx, "rebase-todo-action-1");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::FixupWithMessage,
                RebaseTodoAction::Pick
            ]
        );
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "starting a Fixup -c plan should pause without a Git error: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository paused at Fixup -c");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert!(view.branch.detached);
        assert_eq!(
            view.files
                .iter()
                .map(|file| {
                    (
                        file.path.as_str(),
                        file.staged,
                        file.unstaged,
                        file.conflicted,
                    )
                })
                .collect::<Vec<_>>(),
            vec![("feature-2.txt", true, false, false)]
        );
        let pause = view.rebase_pause.as_ref().expect("Fixup -c pause detail");
        assert_eq!(pause.kind, RebasePauseKindView::FixupMessage);
        assert_eq!(pause.subject.as_deref(), Some("feature 2"));
        assert_eq!(
            pause.commit_oid.as_deref(),
            Some(original_second_oid.as_str())
        );
        let prepared = pause
            .message
            .as_deref()
            .expect("Fixup -c carries Git's prepared message");
        assert!(prepared.starts_with("# This is a combination of 2 commits."));
        assert!(prepared.contains("# The 1st commit message will be skipped:"));
        assert!(prepared.contains("# feature 1"));
        assert!(prepared.contains("feature 2"));
        let seeded = app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone());
        assert_eq!(seeded, prepared);
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            pause.commit_oid
        );
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("rebase-pause-fixup-message").is_some());
        assert!(cx.debug_bounds("fixup-message-input").is_some());
        assert!(cx.debug_bounds("rebase-pause-squash").is_none());
        assert!(cx.debug_bounds("squash-message-input").is_none());
        assert!(cx.debug_bounds("reword-message-input").is_none());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        let paused_head = repository.head_oid();
        assert_eq!(
            repository.git(&["log", "-3", "--format=%s"]),
            "feature 1\nmain change\nbase"
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1"]),
            "A  feature-2.txt"
        );

        app.update(cx, |app, cx| {
            app.reword_message_value.update(cx, |value, cx| {
                value.clear();
                cx.notify();
            });
            cx.notify();
        });
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        let error = error.expect("an empty Fixup -c message must be rejected locally");
        assert_eq!(error.code, "invalid_input");
        assert_eq!(error.message, "Fixup -c message must not be empty");
        let view = view.expect("repository remains at the Fixup -c pause");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert_eq!(
            view.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::FixupMessage)
        );
        assert_eq!(
            repository.head_oid(),
            paused_head,
            "empty-message validation must not touch Git"
        );
        assert!(cx.debug_bounds("fixup-message-input").is_some());

        click(cx, "fixup-message-input");
        cx.simulate_input("Rewritten fixup message");
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            "Rewritten fixup message"
        );
        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            error.is_none(),
            "applying the Fixup -c message failed: {error:?}"
        );
        let view = view.expect("repository after completing the Fixup -c rebase");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(!view.branch.detached);
        assert!(view.files.is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(cx.debug_bounds("fixup-message-input"), None);
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 3\nRewritten fixup message\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        for index in 1..=3 {
            assert_eq!(
                repository.git(&["show", &format!("HEAD:feature-{index}.txt")]),
                format!("feature {index}")
            );
        }
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(
            app.read_with(cx, |app, cx| app.reword_message_value.read(cx).clone()),
            ""
        );
        assert_eq!(
            app_state(&app, cx, |app| app.reword_message_target.clone()),
            None
        );
        assert_ne!(repository.head_oid(), initial_head);
    }

    #[gpui::test]
    async fn rebase_todo_editor_exec_runs_command_from_keyed_row_input_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = rebase_stack_ui_fixture();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        for _ in 0..8 {
            click(cx, "rebase-todo-action-1");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::PickAndExec,
                RebaseTodoAction::Pick
            ]
        );
        assert!(cx.debug_bounds("rebase-todo-exec-input-0").is_none());
        assert!(cx.debug_bounds("rebase-todo-exec-input-1").is_some());
        let editor_head = repository.head_oid();
        click(cx, "rebase-todo-start-button");
        let (error, editor) = app_state(&app, cx, |app| {
            (app.error.clone(), app.rebase_todo_editor.clone())
        });
        let error = error.expect("an empty exec command must be rejected locally");
        assert_eq!(error.code, "invalid_input");
        assert_eq!(error.message, "Exec at position 2 needs a shell command.");
        assert!(editor.is_some());
        assert_eq!(repository.head_oid(), editor_head);
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert!(
            repository
                .git(&["branch", "--list", "ghd-exec-marker"])
                .is_empty()
        );

        click(cx, "rebase-todo-exec-input-1");
        cx.simulate_input("git branch ghd-exec-marker");
        let command = app.read_with(cx, |app, cx| {
            app.rebase_todo_editor
                .as_ref()
                .expect("todo editor remains open")
                .rows[1]
                .exec_command
                .read(cx)
                .clone()
        });
        assert_eq!(command, "git branch ghd-exec-marker");

        // Move the Exec row above the first commit, edit it through the input
        // now at index 0, then move it back. The keyed editor state must keep
        // editing the same row's command entity across reorder operations.
        click(cx, "rebase-todo-up-1");
        assert_eq!(
            rebase_todo_subjects(&app, cx),
            vec!["feature 2", "feature 1", "feature 3"]
        );
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::PickAndExec,
                RebaseTodoAction::Pick,
                RebaseTodoAction::Pick
            ]
        );
        assert!(cx.debug_bounds("rebase-todo-exec-input-0").is_some());
        assert!(cx.debug_bounds("rebase-todo-exec-input-1").is_none());
        click(cx, "rebase-todo-exec-input-0");
        cx.simulate_keystrokes("end");
        cx.simulate_input(" && git branch ghd-exec-marker-2");
        let command_after_move = app.read_with(cx, |app, cx| {
            app.rebase_todo_editor
                .as_ref()
                .expect("todo editor remains open")
                .rows[0]
                .exec_command
                .read(cx)
                .clone()
        });
        assert_eq!(
            command_after_move,
            "git branch ghd-exec-marker && git branch ghd-exec-marker-2"
        );
        click(cx, "rebase-todo-down-0");
        assert_eq!(
            rebase_todo_subjects(&app, cx),
            vec!["feature 1", "feature 2", "feature 3"]
        );
        let command_moved_back = app.read_with(cx, |app, cx| {
            app.rebase_todo_editor
                .as_ref()
                .expect("todo editor remains open")
                .rows[1]
                .exec_command
                .read(cx)
                .clone()
        });
        assert_eq!(command_moved_back, command_after_move);

        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "using an Exec todo plan should complete: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository after Exec todo");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(view.files.is_empty());
        assert_eq!(
            repository.git(&["log", "-5", "--format=%s"]),
            "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "5");
        let feature_two_oid = repository.git(&["rev-parse", "HEAD~1"]);
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/ghd-exec-marker"]),
            feature_two_oid
        );
        assert_eq!(
            repository.git(&["rev-parse", "refs/heads/ghd-exec-marker-2"]),
            feature_two_oid
        );
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
        assert_eq!(cx.debug_bounds("rebase-todo-exec-input-1"), None);
    }

    #[gpui::test]
    async fn rebase_todo_editor_exec_failure_pauses_and_continue_via_gpui(cx: &mut TestAppContext) {
        let repository = rebase_stack_ui_fixture();
        let main_oid = repository.git(&["rev-parse", "main"]);
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("feature"));
        let branches = app_state(&app, cx, |app| app.branches.clone());
        let main_index = branches
            .iter()
            .position(|branch| branch.name == "main")
            .expect("main branch in list");
        click(cx, leaked_selector("branch-row", main_index));
        assert_idle(&app, cx);
        click(cx, "rebase-todo-open");
        assert_idle(&app, cx);
        for _ in 0..8 {
            click(cx, "rebase-todo-action-1");
        }
        assert_eq!(
            rebase_todo_actions(&app, cx),
            vec![
                RebaseTodoAction::Pick,
                RebaseTodoAction::PickAndExec,
                RebaseTodoAction::Pick
            ]
        );
        click(cx, "rebase-todo-exec-input-1");
        cx.simulate_input("false");
        click(cx, "rebase-todo-start-button");
        assert_idle(&app, cx);
        let (error, view, editor) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.repository.clone(),
                app.rebase_todo_editor.clone(),
            )
        });
        assert!(
            error.is_none(),
            "an exec failure should be shown as a paused rebase: {error:?}"
        );
        assert!(editor.is_none());
        let view = view.expect("repository paused at a failed exec");
        assert_eq!(view.operation, Some(RepositoryOperationView::Rebase));
        assert!(view.branch.detached);
        assert!(view.files.is_empty());
        let pause = view
            .rebase_pause
            .as_ref()
            .expect("exec failure pause detail");
        assert_eq!(pause.kind, RebasePauseKindView::ExecFailed);
        assert_eq!(pause.subject.as_deref(), Some("false"));
        assert!(cx.debug_bounds("operation-banner").is_some());
        assert!(cx.debug_bounds("rebase-pause-exec-failed").is_some());
        assert!(cx.debug_bounds("skip-rebase-button").is_none());
        assert!(cx.debug_bounds("keep-empty-rebase-button").is_none());
        assert!(cx.debug_bounds("continue-rebase-button").is_some());
        assert_eq!(
            repository.git(&["log", "-4", "--format=%s"]),
            "feature 2\nfeature 1\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(repository.git(&["branch", "--show-current"]), "");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());

        click(cx, "continue-rebase-button");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(
            error.is_none(),
            "Continue should resume at the next todo after an exec failure: {error:?}"
        );
        let view = view.expect("repository after continuing past the exec failure");
        assert_eq!(view.operation, None);
        assert_eq!(view.rebase_pause, None);
        assert_eq!(view.branch.head.as_deref(), Some("feature"));
        assert!(view.files.is_empty());
        assert_eq!(cx.debug_bounds("operation-banner"), None);
        assert_eq!(
            repository.git(&["log", "-5", "--format=%s"]),
            "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
        );
        assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "5");
        assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), main_oid);
        assert_eq!(repository.git(&["branch", "--show-current"]), "feature");
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
    }

    #[gpui::test]
    async fn primary_action_buttons_activate_with_enter_and_space_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = modified_repository();
        let (app, cx) = add_app(cx);
        let path = repository.path().to_string_lossy().into_owned();

        click(cx, "repository-path-input");
        cx.simulate_input(&path);
        cx.run_until_parked();
        press_keys(cx, "tab");
        assert_focused_label(cx, "Open repository");

        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        let (view, error) = app_state(&app, cx, |app| (app.repository.clone(), app.error.clone()));
        assert!(error.is_none(), "Enter on Open failed: {error:?}");
        assert_eq!(
            view.expect("Enter should open the repository")
                .branch
                .head
                .as_deref(),
            Some("main")
        );
        assert_focused_label(cx, "Open repository");

        press_keys(cx, "tab");
        assert_focused_label(cx, "Refresh repository");
        let generation_before = app_state(&app, cx, |app| app.view_generation);
        activate_with_key(cx, "space");
        assert_idle(&app, cx);
        let (error, generation_after, status) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.view_generation,
                app.status_message.clone(),
            )
        });
        assert!(error.is_none(), "Space on Refresh failed: {error:?}");
        assert!(
            generation_after > generation_before,
            "Space on Refresh should reload the repository view"
        );
        assert!(status.contains("refreshed"), "unexpected status: {status}");

        tab_until(cx, "Stage tracked.txt");
        activate_with_key(cx, "space");
        assert_idle(&app, cx);
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "tracked.txt"]),
            "M  tracked.txt"
        );

        click(cx, "commit-message-input");
        cx.simulate_input("keyboard commit");
        cx.run_until_parked();
        tab_until(cx, "Commit staged changes");
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        let (error, view) = app_state(&app, cx, |app| (app.error.clone(), app.repository.clone()));
        assert!(error.is_none(), "Enter on Commit failed: {error:?}");
        assert!(view.expect("repository after commit").files.is_empty());
        assert_eq!(
            repository.git(&["log", "-1", "--format=%s"]),
            "keyboard commit"
        );
        assert!(repository.git(&["status", "--porcelain=v1"]).is_empty());
    }

    #[gpui::test]
    async fn file_rows_activate_with_enter_and_space_via_gpui(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("alpha.txt", "one\n");
        repository.write("beta.txt", "one\n");
        repository.commit("base");
        repository.write("alpha.txt", "two\n");
        repository.write("beta.txt", "two\n");
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.files.len(), 2);

        tab_until(cx, "File: alpha.txt");
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        let (selected, diff) = app_state(&app, cx, |app| {
            (app.selected_file.clone(), app.diff.clone())
        });
        assert_eq!(selected.as_deref(), Some("alpha.txt"));
        assert_eq!(diff.expect("Enter should load a diff").path, "alpha.txt");

        tab_until(cx, "File: beta.txt");
        activate_with_key(cx, "space");
        assert_idle(&app, cx);
        let (selected, diff) = app_state(&app, cx, |app| {
            (app.selected_file.clone(), app.diff.clone())
        });
        assert_eq!(selected.as_deref(), Some("beta.txt"));
        assert_eq!(diff.expect("Space should load a diff").path, "beta.txt");
        assert_focused_label(cx, "File: beta.txt");

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        let alpha = accessibility_node(nodes, "File: alpha.txt");
        assert_eq!(alpha["aria"]["role"], "ListItem");
        assert_eq!(alpha["aria"]["selected"], false);
        let beta = accessibility_node(nodes, "File: beta.txt");
        assert_eq!(beta["aria"]["role"], "ListItem");
        assert_eq!(beta["aria"]["selected"], true);
        let actions = beta["aria"]["on_action"]
            .as_array()
            .expect("file row on_action list");
        assert!(actions.iter().any(|action| action == "Click"));
        assert!(actions.iter().any(|action| action == "Focus"));
    }

    #[gpui::test]
    async fn branch_rows_activate_with_enter_and_space_via_gpui(cx: &mut TestAppContext) {
        let repository = cherry_pick_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));

        tab_until(cx, "Branch: feature");
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        let (selected, subjects) = app_state(&app, cx, |app| {
            (
                app.selected_branch.clone(),
                app.history
                    .iter()
                    .map(|commit| commit.subject.clone())
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(selected.as_deref(), Some("refs/heads/feature"));
        assert_eq!(subjects, vec!["feature work", "base"]);

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        let feature = accessibility_node(nodes, "Branch: feature");
        assert_eq!(feature["aria"]["role"], "ListItem");
        assert_eq!(feature["aria"]["selected"], true);
        assert_eq!(
            accessibility_node(nodes, "Branch: main")["aria"]["selected"],
            false
        );
        assert_eq!(
            accessibility_node(nodes, "Branches")["aria"]["role"],
            "List"
        );

        tab_until(cx, "Branch: main");
        activate_with_key(cx, "space");
        assert_idle(&app, cx);
        let (selected, subjects) = app_state(&app, cx, |app| {
            (
                app.selected_branch.clone(),
                app.history
                    .iter()
                    .map(|commit| commit.subject.clone())
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(selected.as_deref(), Some("refs/heads/main"));
        assert_eq!(subjects, vec!["main work", "base"]);
        assert_focused_label(cx, "Branch: main");

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Branch: main")["aria"]["selected"],
            true
        );
        assert_eq!(
            accessibility_node(nodes, "Branch: feature")["aria"]["selected"],
            false
        );
    }

    #[gpui::test]
    async fn history_rows_activate_with_enter_and_space_via_gpui(cx: &mut TestAppContext) {
        let repository = revert_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.branch.head.as_deref(), Some("main"));
        let commits = app_state(&app, cx, |app| app.history.clone());
        assert_eq!(
            commits
                .iter()
                .map(|commit| commit.subject.as_str())
                .collect::<Vec<_>>(),
            vec!["later work", "add feature", "base"]
        );
        let label = |commit: &CommitSummaryView| {
            format!("Commit {}: {}", short_oid(&commit.oid), commit.subject)
        };
        let first_label = label(&commits[0]);
        let second_label = label(&commits[1]);

        tab_until(cx, &first_label);
        activate_with_key(cx, "enter");
        let (selected, range) = app_state(&app, cx, |app| {
            (
                app.selected_commit.clone(),
                app.selected_commit_range.clone(),
            )
        });
        assert_eq!(selected.as_deref(), Some(commits[0].oid.as_str()));
        assert!(range.is_none(), "Enter should select a single history row");
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        let first = accessibility_node(nodes, &first_label);
        assert_eq!(first["aria"]["role"], "ListItem");
        assert_eq!(first["aria"]["selected"], true);
        assert_eq!(accessibility_node(nodes, "History")["aria"]["role"], "List");

        tab_until(cx, &second_label);
        activate_with_key(cx, "space");
        let selected = app_state(&app, cx, |app| app.selected_commit.clone());
        assert_eq!(selected.as_deref(), Some(commits[1].oid.as_str()));
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, &second_label)["aria"]["selected"],
            true
        );
        assert_eq!(
            accessibility_node(nodes, &first_label)["aria"]["selected"],
            false
        );

        // Space on the selected row clears it again, exactly like a mouse
        // click; Enter selects it once more.
        activate_with_key(cx, "space");
        assert_eq!(app_state(&app, cx, |app| app.selected_commit.clone()), None);
        activate_with_key(cx, "enter");
        assert_eq!(
            app_state(&app, cx, |app| app.selected_commit.clone()).as_deref(),
            Some(commits[1].oid.as_str())
        );
    }

    #[gpui::test]
    async fn keyboard_inline_confirmations_and_toggles_via_gpui(cx: &mut TestAppContext) {
        let repository = modified_repository();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.files.len(), 1);
        let before =
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree");

        // Discard, then cancel, entirely from the keyboard.
        tab_until(cx, "Discard tracked.txt");
        activate_with_key(cx, "enter");
        assert_eq!(
            app_state(&app, cx, |app| app.pending_discard.clone()).as_deref(),
            Some("tracked.txt")
        );
        tab_until(cx, "Cancel discard");
        activate_with_key(cx, "space");
        assert_eq!(app_state(&app, cx, |app| app.pending_discard.clone()), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree"),
            before
        );
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "tracked.txt"]),
            "M tracked.txt"
        );

        // Discard again and confirm from the keyboard this time.
        tab_until(cx, "Discard tracked.txt");
        activate_with_key(cx, "space");
        assert!(cx.debug_bounds("discard-confirmation").is_some());
        tab_until(cx, "Discard unstaged changes");
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        assert_eq!(app_state(&app, cx, |app| app.pending_discard.clone()), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree"),
            "one\n"
        );
        assert!(
            repository
                .git(&["status", "--porcelain=v1", "--", "tracked.txt"])
                .is_empty()
        );

        // Toggle controls respond to both activation keys and report state.
        tab_until(cx, "Amend last commit");
        activate_with_key(cx, "space");
        assert!(app_state(&app, cx, |app| app.amend));
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        let amend = accessibility_node(nodes, "Amend last commit");
        assert_eq!(amend["aria"]["role"], "CheckBox");
        assert_eq!(amend["aria"]["toggled"], "True");
        activate_with_key(cx, "enter");
        assert!(!app_state(&app, cx, |app| app.amend));
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Amend last commit")["aria"]["toggled"],
            "False"
        );
    }

    #[gpui::test]
    async fn unmounting_inline_confirmation_restores_focus_to_top_bar_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = modified_repository();
        let (app, cx) = add_app(cx);
        open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);

        // Cancel unmounts both confirmation buttons without starting a write.
        tab_until(cx, "Discard tracked.txt");
        activate_with_key(cx, "enter");
        tab_until(cx, "Cancel discard");
        activate_with_key(cx, "space");
        assert_eq!(app_state(&app, cx, |app| app.pending_discard.clone()), None);
        assert_focused_label(cx, "Refresh repository");

        // Confirm also unmounts the focused button when the write completes.
        tab_until(cx, "Discard tracked.txt");
        activate_with_key(cx, "space");
        tab_until(cx, "Discard unstaged changes");
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);
        assert_eq!(app_state(&app, cx, |app| app.pending_discard.clone()), None);
        assert_eq!(
            fs::read_to_string(repository.path().join("tracked.txt")).expect("read worktree"),
            "one\n"
        );
        assert_focused_label(cx, "Refresh repository");
    }

    #[gpui::test]
    async fn actionable_controls_expose_roles_labels_and_states_via_gpui(cx: &mut TestAppContext) {
        let repository = hunk_batch_ui_fixture();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        assert_eq!(opened.files.len(), 1);
        click(cx, "file-select-0");
        assert_idle(&app, cx);
        let commit = app_state(&app, cx, |app| app.history[0].clone());

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        for label in ["Open repository", "Refresh repository", "Create branch"] {
            let node = accessibility_node(nodes, label);
            assert_eq!(
                node["aria"]["role"], "Button",
                "{label} should expose a Button role"
            );
            let actions = node["aria"]["on_action"]
                .as_array()
                .unwrap_or_else(|| panic!("{label} should have an on_action list"));
            assert!(
                actions.iter().any(|action| action == "Focus"),
                "{label} should be focusable"
            );
            assert!(
                actions.iter().any(|action| action == "Click"),
                "{label} should expose Click"
            );
        }
        assert_eq!(
            accessibility_node(nodes, "Branches")["aria"]["role"],
            "List"
        );
        let branch = accessibility_node(nodes, "Branch: main");
        assert_eq!(branch["aria"]["role"], "ListItem");
        assert_eq!(branch["aria"]["selected"], true);

        assert_eq!(
            accessibility_node(nodes, "Changed files")["aria"]["role"],
            "List"
        );
        let file = accessibility_node(nodes, "File: notes.txt");
        assert_eq!(file["aria"]["role"], "ListItem");
        assert_eq!(file["aria"]["selected"], true);
        assert_eq!(
            accessibility_node(nodes, "Stage notes.txt")["aria"]["role"],
            "Button"
        );
        assert_eq!(
            accessibility_node(nodes, "Discard notes.txt")["aria"]["role"],
            "Button"
        );

        let commit_label = format!("Commit {}: {}", short_oid(&commit.oid), commit.subject);
        assert_eq!(
            accessibility_node(nodes, &commit_label)["aria"]["role"],
            "ListItem"
        );
        assert_eq!(
            accessibility_node(nodes, &commit_label)["aria"]["selected"],
            false
        );

        let unstaged = accessibility_node(nodes, "Unstaged diff");
        assert_eq!(unstaged["aria"]["role"], "Tab");
        assert_eq!(unstaged["aria"]["selected"], true);
        let hunk = accessibility_node(nodes, "Select hunk 1");
        assert_eq!(hunk["aria"]["role"], "CheckBox");
        assert_eq!(hunk["aria"]["toggled"], "False");
        assert_eq!(
            accessibility_node(nodes, "Stage hunk 1")["aria"]["role"],
            "Button"
        );

        let amend = accessibility_node(nodes, "Amend last commit");
        assert_eq!(amend["aria"]["role"], "CheckBox");
        assert_eq!(amend["aria"]["toggled"], "False");
        let commit_button = accessibility_node(nodes, "Commit staged changes");
        assert_eq!(commit_button["aria"]["role"], "Button");
        let disabled = commit_button["aria"]["description"]
            .as_str()
            .expect("disabled commit should explain why");
        assert!(
            disabled.contains("Disabled"),
            "unexpected disabled description: {disabled}"
        );

        // A visually disabled control may be focused, but neither activation
        // key may run its command.
        let log_before = repository.git(&["log", "--format=%H"]);
        tab_until(cx, "Commit staged changes");
        activate_with_key(cx, "enter");
        activate_with_key(cx, "space");
        assert_eq!(repository.git(&["log", "--format=%H"]), log_before);
        assert!(app_state(&app, cx, |app| app.error.is_none()));
        assert_eq!(
            repository.git(&["status", "--porcelain=v1", "--", "notes.txt"]),
            "M notes.txt"
        );

        // Hunk selection is a CheckBox toggle reachable and switchable by
        // keyboard, and its toggled state is reflected in the a11y tree.
        tab_until(cx, "Select hunk 1");
        activate_with_key(cx, "space");
        assert_eq!(
            app_state(&app, cx, |app| app
                .selected_hunks
                .iter()
                .copied()
                .collect::<Vec<_>>()),
            vec![0]
        );
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Select hunk 1")["aria"]["toggled"],
            "True"
        );
        assert_eq!(
            accessibility_node(nodes, "Stage selected hunks (1)")["aria"]["role"],
            "Button"
        );
    }

    #[test]
    fn saved_repository_preference_survives_restart_and_startup_path_precedence() {
        let db_dir = tempfile::tempdir().expect("registry tempdir");
        let db_path = db_dir.path().join("registry.sqlite3");
        let repo_a = db_dir.path().join("repo-a");
        let repo_b = db_dir.path().join("repo-b");
        fs::create_dir_all(&repo_a).expect("create repo-a");
        fs::create_dir_all(&repo_b).expect("create repo-b");

        let mut registry = Registry::open(&db_path).expect("create registry");
        let first = registry.add_repository(&repo_a).expect("register repo-a");
        registry.add_repository(&repo_b).expect("register repo-b");
        registry
            .set_preference(REGISTRY_LAST_REPOSITORY_KEY, &first.id.to_string())
            .expect("save last repository");
        assert_eq!(
            saved_repository_path(&registry).expect("read saved repository"),
            Some(repo_a.clone())
        );
        drop(registry);

        let mut reopened = Registry::open(&db_path).expect("reopen registry");
        assert_eq!(
            saved_repository_path(&reopened).expect("read reopened repository"),
            Some(repo_a.clone()),
            "the saved preference must survive reopening the registry"
        );

        let (initial, auto_open) =
            choose_initial_repository(None, Some(repo_a.clone()), Some(repo_b.clone()));
        assert_eq!(initial, repo_a.to_string_lossy().into_owned());
        assert!(
            auto_open,
            "a restored repository preference should open that repository"
        );
        let (initial, auto_open) = choose_initial_repository(
            Some("typed-path".into()),
            Some(repo_a.clone()),
            Some(repo_b.clone()),
        );
        assert_eq!(initial, "typed-path");
        assert!(auto_open, "an explicit startup path stays first");
        let (initial, auto_open) = choose_initial_repository(None, None, Some(repo_b.clone()));
        assert_eq!(initial, repo_b.to_string_lossy().into_owned());
        assert!(!auto_open, "a bare working directory is only prefilled");

        reopened
            .set_preference(REGISTRY_LAST_REPOSITORY_KEY, "not-a-repository-id")
            .expect("write invalid preference");
        assert_eq!(
            saved_repository_path(&reopened).expect("fallback read"),
            Some(repo_b),
            "an invalid preference falls back to the most recently active repository"
        );
    }

    #[gpui::test]
    async fn opening_repository_records_registry_and_restores_it_after_reopen_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let registry_dir = tempfile::tempdir().expect("registry tempdir");
        let registry_path = registry_dir.path().join("registry.sqlite3");
        let registry = Registry::open(&registry_path).expect("open registry");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        let view = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let (records, preference) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                registry.list_repositories().expect("list repositories"),
                registry
                    .get_preference(REGISTRY_LAST_REPOSITORY_KEY)
                    .expect("read last repository preference"),
            )
        });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].path, PathBuf::from(&view.root_path));
        assert!(records[0].last_opened_at.is_some());
        assert_eq!(preference, Some(records[0].id.to_string()));

        let reopened = Registry::open(&registry_path).expect("reopen registry");
        assert_eq!(
            saved_repository_path(&reopened).expect("read saved repository"),
            Some(PathBuf::from(&view.root_path)),
            "a fresh registry handle must resolve the repository saved by the UI"
        );
    }

    #[gpui::test]
    async fn repository_opens_without_registry_and_reports_degraded_storage_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let (app, cx) = add_app_with_registry(cx, String::new(), None);
        let path = repository.path().to_string_lossy().into_owned();
        click(cx, "repository-path-input");
        cx.simulate_input(&path);
        cx.simulate_keystrokes("enter");
        assert_idle(&app, cx);

        let (view, error) = app_state(&app, cx, |app| (app.repository.clone(), app.error.clone()));
        assert!(
            view.is_some(),
            "the repository must still open without a registry"
        );
        let error = error.expect("degraded storage must be visible");
        assert_eq!(error.code, "registry_unavailable");
        assert!(error.message.contains("saved repositories"));
        assert!(app_state(&app, cx, |app| app.registry.is_none()));
    }

    #[gpui::test]
    async fn registry_write_failure_is_reported_without_blocking_repository_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let (app, cx) = add_app(cx);
        app.update(cx, |app, cx| {
            app.remember_opened_repository("relative/path");
            cx.notify();
        });
        let (error, status) = app_state(&app, cx, |app| {
            (app.error.clone(), app.status_message.clone())
        });
        let error = error.expect("a failed registry write must be reported");
        assert_eq!(error.code, "registry_unavailable");
        assert!(error.message.contains("could not be saved"));
        assert!(status.contains("registry"));
    }

    #[gpui::test]
    async fn recent_repository_list_opens_saved_repository_and_hands_focus_to_top_bar_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let path_label = repository.path().to_string_lossy().into_owned();
        let open_label = format!("Open recent repository: {path_label}");
        let remove_label = format!("Remove from recent repositories: {path_label}");

        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        let record = registry
            .add_repository(repository.path())
            .expect("register repository");
        registry
            .set_repository_alias(record.id, Some("Work notes"))
            .expect("set repository alias");
        registry
            .set_preference(REGISTRY_LAST_REPOSITORY_KEY, &record.id.to_string())
            .expect("save last repository");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, &open_label)["aria"]["role"],
            "Button"
        );
        assert_eq!(
            accessibility_node(nodes, &remove_label)["aria"]["role"],
            "Button"
        );
        assert_eq!(
            app_state(&app, cx, |app| app.recent_repositories[0].alias.clone()),
            Some("Work notes".into())
        );

        tab_until(cx, &open_label);
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);

        let path_text = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        let (view, error, working) = app_state(&app, cx, |app| {
            (app.repository.clone(), app.error.clone(), app.working)
        });
        assert!(error.is_none(), "recent repository open failed: {error:?}");
        assert!(!working);
        let view = view.expect("recent repository should open");
        assert_same_canonical_path(
            Path::new(&view.root_path),
            repository.path(),
            "the opened view should refer to the saved repository",
        );
        assert_eq!(path_text, path_label);
        assert_focused_label(cx, "Open repository");

        let (records, preference) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                registry.list_repositories().expect("list repositories"),
                registry
                    .get_preference(REGISTRY_LAST_REPOSITORY_KEY)
                    .expect("read last repository preference"),
            )
        });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, record.id);
        assert!(records[0].last_opened_at.is_some());
        assert_eq!(records[0].alias.as_deref(), Some("Work notes"));
        assert_eq!(preference, Some(record.id.to_string()));
    }

    #[gpui::test]
    async fn top_bar_repository_switcher_lists_and_opens_saved_repositories_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let alpha = GitFixture::new();
        alpha.write("alpha.txt", "alpha\n");
        alpha.commit("alpha");
        let beta = GitFixture::new();
        beta.write("beta.txt", "beta\n");
        beta.commit("beta");
        let alpha_path_label = alpha.path().to_string_lossy().into_owned();

        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        let alpha_record = registry
            .add_repository(alpha.path())
            .expect("register alpha");
        registry
            .set_repository_alias(alpha_record.id, Some("Alpha notes"))
            .expect("alias alpha");
        let beta_record = registry.add_repository(beta.path()).expect("register beta");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        let trigger = accessibility_node(nodes, "Choose repository");
        assert_eq!(trigger["aria"]["role"], "Button");
        assert_eq!(
            trigger["aria"]["expanded"], false,
            "the closed switcher must not report itself as expanded"
        );

        click(cx, "repository-switcher-trigger");
        cx.run_until_parked();
        let menu_bounds = cx
            .debug_bounds("repository-switcher-menu")
            .expect("the repository switcher menu should open");
        let trigger_bounds = cx
            .debug_bounds("repository-switcher-trigger")
            .expect("the repository switcher trigger");
        assert!(
            menu_bounds.top() >= trigger_bounds.bottom(),
            "the menu should be positioned below its trigger"
        );
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Choose repository")["aria"]["expanded"],
            true
        );
        let alpha_label = format!("Switch to repository: Alpha notes — {alpha_path_label}");
        assert_eq!(
            accessibility_node(nodes, &alpha_label)["aria"]["role"],
            "Button"
        );

        let alpha_selector = leaked_selector(
            "repository-switcher-item",
            alpha_record.id.as_i64() as usize,
        );
        let beta_selector =
            leaked_selector("repository-switcher-item", beta_record.id.as_i64() as usize);
        let alpha_bounds = cx.debug_bounds(alpha_selector).expect("alpha menu row");
        let beta_bounds = cx.debug_bounds(beta_selector).expect("beta menu row");
        assert!(
            beta_bounds.top() < alpha_bounds.top(),
            "the most recently added repository should be listed first"
        );

        click(cx, alpha_selector);
        assert_idle(&app, cx);
        let (view, error, switcher_open, recent) = app_state(&app, cx, |app| {
            (
                app.repository.clone(),
                app.error.clone(),
                app.repository_switcher_open,
                app.recent_repositories.clone(),
            )
        });
        let path_text = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        assert!(error.is_none(), "switcher open failed: {error:?}");
        let view = view.expect("the chosen saved repository should open");
        assert_same_canonical_path(
            Path::new(&view.root_path),
            alpha.path(),
            "the switcher should open the chosen repository",
        );
        assert_eq!(path_text, alpha_path_label);
        assert!(!switcher_open);
        assert_eq!(cx.debug_bounds("repository-switcher-menu"), None);
        assert_eq!(
            recent.first().map(|record| record.id),
            Some(alpha_record.id),
            "the chosen repository should move to the front of the recent list"
        );
        assert_focused_label(cx, "Open repository");
    }

    #[gpui::test]
    async fn repository_switcher_closes_without_changing_the_open_repository_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = modified_repository();
        let head_before = repository.head_oid();
        let (app, cx) = add_app(cx);
        let opened = open_with_enter(&app, cx, repository.path());
        assert_idle(&app, cx);
        let opened_oid = opened.branch.oid.clone();
        let path_before = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());

        click(cx, "repository-switcher-trigger");
        cx.run_until_parked();
        assert!(cx.debug_bounds("repository-switcher-menu").is_some());
        press_keys(cx, "escape");
        assert!(!app_state(&app, cx, |app| app.repository_switcher_open));
        assert_eq!(cx.debug_bounds("repository-switcher-menu"), None);

        click(cx, "repository-switcher-trigger");
        cx.run_until_parked();
        assert!(cx.debug_bounds("repository-switcher-menu").is_some());
        click(cx, "repository-switcher-backdrop");
        cx.run_until_parked();
        assert!(!app_state(&app, cx, |app| app.repository_switcher_open));
        assert_eq!(cx.debug_bounds("repository-switcher-menu"), None);

        let (view, error) = app_state(&app, cx, |app| (app.repository.clone(), app.error.clone()));
        let path_after = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        assert!(error.is_none());
        assert_eq!(
            view.expect("the open repository should remain").branch.oid,
            opened_oid
        );
        assert_eq!(path_after, path_before);
        assert_eq!(repository.head_oid(), head_before);
    }

    #[gpui::test]
    async fn repository_switcher_is_keyboard_operable_via_gpui(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("keyboard.txt", "keyboard\n");
        repository.commit("keyboard");
        let path_label = repository.path().to_string_lossy().into_owned();
        let title = repository
            .path()
            .file_name()
            .expect("temporary repository folder name")
            .to_string_lossy()
            .into_owned();
        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        registry
            .add_repository(repository.path())
            .expect("register repository");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        tab_until(cx, "Choose repository");
        activate_with_key(cx, "enter");
        assert!(app_state(&app, cx, |app| app.repository_switcher_open));
        assert_focused_label(cx, "Choose repository");

        press_keys(cx, "tab");
        let item_label = format!("Switch to repository: {title} — {path_label}");
        assert_focused_label(cx, &item_label);
        activate_with_key(cx, "enter");
        assert_idle(&app, cx);

        let (view, error) = app_state(&app, cx, |app| (app.repository.clone(), app.error.clone()));
        assert!(error.is_none(), "keyboard switcher open failed: {error:?}");
        assert!(view.is_some(), "the keyboard-chosen repository should open");
        assert!(!app_state(&app, cx, |app| app.repository_switcher_open));
        assert_focused_label(cx, "Open repository");
    }

    #[gpui::test]
    async fn language_switcher_changes_ui_and_persists_locale_via_gpui(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let path_label = repository.path().to_string_lossy().into_owned();
        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        registry
            .add_repository(repository.path())
            .expect("register repository");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::En);
        assert_eq!(crate::i18n::current_locale(), Locale::En);
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Open repository")["aria"]["role"],
            "Button"
        );
        assert_eq!(
            accessibility_node(nodes, "Choose language")["aria"]["role"],
            "Group"
        );

        click(cx, "language-option-zh-CN");
        cx.run_until_parked();
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::ZhCn);
        assert_eq!(crate::i18n::current_locale(), Locale::ZhCn);
        assert_eq!(
            app_state(&app, cx, |app| app.status_message.clone()),
            "界面语言已设为简体中文。"
        );
        let saved = app_state(&app, cx, |app| {
            app.registry
                .as_ref()
                .expect("registry")
                .get_preference(LOCALE_PREFERENCE_KEY)
                .expect("read locale preference")
        });
        assert_eq!(saved.as_deref(), Some("zh-CN"));
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "打开仓库")["aria"]["role"],
            "Button"
        );
        assert_eq!(
            accessibility_node(nodes, "选择语言")["aria"]["role"],
            "Group"
        );
        assert!(
            nodes
                .values()
                .all(|node| node["aria"]["label"].as_str() != Some("Open repository")),
            "English-only label should be gone after switching to zh-CN"
        );
        let recent_open = crate::i18n::tf_for(
            Locale::ZhCn,
            "recent.open_label",
            &[("path", path_label.as_str())],
        );
        assert_eq!(
            accessibility_node(nodes, &recent_open)["aria"]["role"],
            "Button",
            "dynamic recent-repository label should be translated"
        );

        click(cx, "language-option-ja");
        cx.run_until_parked();
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::Ja);
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "リポジトリを開く")["aria"]["role"],
            "Button"
        );

        click(cx, "language-option-ko");
        cx.run_until_parked();
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::Ko);
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "저장소 열기")["aria"]["role"],
            "Button"
        );

        click(cx, "language-option-en");
        cx.run_until_parked();
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::En);
        assert_eq!(crate::i18n::current_locale(), Locale::En);
        let saved = app_state(&app, cx, |app| {
            app.registry
                .as_ref()
                .expect("registry")
                .get_preference(LOCALE_PREFERENCE_KEY)
                .expect("read locale preference")
        });
        assert_eq!(saved.as_deref(), Some("en"));
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Open repository")["aria"]["role"],
            "Button"
        );
    }

    #[gpui::test]
    async fn saved_locale_preference_is_restored_at_startup_via_gpui(cx: &mut TestAppContext) {
        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        registry
            .set_preference(LOCALE_PREFERENCE_KEY, "zh-CN")
            .expect("save locale preference");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::ZhCn);
        assert_eq!(crate::i18n::current_locale(), Locale::ZhCn);
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "打开仓库")["aria"]["role"],
            "Button"
        );
        crate::i18n::set_locale(Locale::En);
    }

    #[gpui::test]
    async fn unsupported_locale_preference_falls_back_to_english_via_gpui(cx: &mut TestAppContext) {
        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        registry
            .set_preference(LOCALE_PREFERENCE_KEY, "fr-FR")
            .expect("save unsupported locale preference");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));
        assert_eq!(app_state(&app, cx, |app| app.locale), Locale::En);
        let tree = accessibility_tree(cx);
        let nodes = tree["nodes"].as_object().expect("accessibility nodes");
        assert_eq!(
            accessibility_node(nodes, "Open repository")["aria"]["role"],
            "Button"
        );
    }

    #[gpui::test]
    async fn forwarded_instance_path_opens_repository_via_gpui(cx: &mut TestAppContext) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let repo_path = repository.path().to_path_buf();
        let (app, cx) = add_app(cx);
        assert!(app_state(&app, cx, |app| app.repository.is_none()));

        app.update(cx, |app, cx| {
            app.handle_instance_message(
                InstanceMessage {
                    path: Some(repo_path.clone()),
                },
                cx,
            );
        });
        assert_idle(&app, cx);

        let (view, error, path_value) = app.read_with(cx, |app, cx| {
            (
                app.repository.clone(),
                app.error.clone(),
                app.path_value.read(cx).clone(),
            )
        });
        assert!(
            error.is_none(),
            "forwarded repository open failed: {error:?}"
        );
        assert!(
            view.is_some(),
            "a forwarded path should open through the normal repository flow"
        );
        assert_eq!(path_value, repo_path.to_string_lossy());
    }

    #[gpui::test]
    async fn forwarded_instance_focus_only_and_busy_requests_leave_the_ui_state_alone_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let repo_path = repository.path().to_path_buf();
        let (app, cx) = add_app(cx);
        let initial_path = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());

        app.update(cx, |app, cx| {
            app.handle_instance_message(InstanceMessage { path: None }, cx);
        });
        cx.run_until_parked();
        let (path_after_focus, repository_after_focus, error_after_focus) =
            app.read_with(cx, |app, cx| {
                (
                    app.path_value.read(cx).clone(),
                    app.repository.clone(),
                    app.error.clone(),
                )
            });
        assert_eq!(path_after_focus, initial_path);
        assert!(repository_after_focus.is_none());
        assert!(error_after_focus.is_none());

        app.update(cx, |app, cx| {
            app.working = true;
            app.handle_instance_message(
                InstanceMessage {
                    path: Some(repo_path.clone()),
                },
                cx,
            );
        });
        cx.run_until_parked();
        let (error, path_after_busy, repository_after_busy) = app.read_with(cx, |app, cx| {
            (
                app.error.clone(),
                app.path_value.read(cx).clone(),
                app.repository.clone(),
            )
        });
        let error = error.expect("a busy primary should refuse the forwarded path visibly");
        assert_eq!(error.code, "repository_busy");
        assert!(error.message.contains("still running"));
        assert_eq!(
            path_after_busy, initial_path,
            "a refused forwarded path must not replace the path field"
        );
        assert!(repository_after_busy.is_none());
        app.update(cx, |app, _| app.working = false);
    }

    #[gpui::test]
    async fn missing_recent_repository_is_removed_with_focus_recovery_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let valid_path_label = repository.path().to_string_lossy().into_owned();
        let valid_open_label = format!("Open recent repository: {valid_path_label}");
        let valid_remove_label = format!("Remove from recent repositories: {valid_path_label}");
        let missing_dir = tempfile::tempdir().expect("temporary missing-path parent");
        let missing_path = missing_dir.path().join("moved-repository");
        let missing_path_label = missing_path.to_string_lossy().into_owned();
        let missing_open_label = format!("Open recent repository: {missing_path_label}");
        let missing_remove_label = format!("Remove from recent repositories: {missing_path_label}");

        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        let valid = registry
            .add_repository(repository.path())
            .expect("register valid repository");
        let missing = registry
            .add_repository(&missing_path)
            .expect("register missing repository");
        registry
            .set_preference(REGISTRY_LAST_REPOSITORY_KEY, &missing.id.to_string())
            .expect("save missing repository as last opened");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        let description = {
            let tree = accessibility_tree(cx);
            let nodes = tree["nodes"].as_object().expect("accessibility nodes");
            let node = accessibility_node(nodes, &missing_open_label);
            assert_eq!(node["aria"]["role"], "Button");
            node["aria"]["description"]
                .as_str()
                .expect("missing recent repository should explain why it is unavailable")
                .to_owned()
        };
        assert!(description.contains("missing or inaccessible"));

        tab_until(cx, &missing_open_label);
        activate_with_key(cx, "enter");
        let (error, working, repository_open, status) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.working,
                app.repository.is_some(),
                app.status_message.clone(),
            )
        });
        let error = error.expect("opening a missing recent repository must be reported");
        assert_eq!(error.code, "recent_repository_unavailable");
        assert!(error.message.contains(&missing_path_label));
        assert!(!working);
        assert!(!repository_open);
        assert!(status.contains("unavailable"));
        assert_eq!(
            app_state(&app, cx, |app| app.recent_repositories.len()),
            2,
            "the missing entry stays listed until the user removes it"
        );

        tab_until(cx, &missing_remove_label);
        activate_with_key(cx, "enter");
        cx.run_until_parked();
        let (remaining_ids, preference, error, status) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.recent_repositories
                    .iter()
                    .map(|record| record.id)
                    .collect::<Vec<_>>(),
                registry
                    .get_preference(REGISTRY_LAST_REPOSITORY_KEY)
                    .expect("read last repository preference"),
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert_eq!(remaining_ids, vec![valid.id]);
        assert_eq!(
            preference, None,
            "removing the last-opened record must clear its stale preference"
        );
        assert!(error.is_none());
        assert!(status.contains("Removed"));
        assert_focused_label(cx, &valid_open_label);

        tab_until(cx, &valid_remove_label);
        activate_with_key(cx, "enter");
        cx.run_until_parked();
        let (records, error, status) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                registry.list_repositories().expect("list repositories"),
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert!(records.is_empty());
        assert!(error.is_none());
        assert!(status.contains("Removed"));
        assert_focused_label(cx, "Open repository");
    }

    #[gpui::test]
    async fn recent_repository_alias_can_be_saved_cancelled_and_cleared_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let path_label = repository.path().to_string_lossy().into_owned();
        let rename_label = format!("Rename repository alias: {path_label}");
        let save_label = format!("Save repository alias: {path_label}");
        let cancel_label = format!("Cancel repository alias edit: {path_label}");
        let mut registry = Registry::open_in_memory().expect("in-memory registry");
        let record = registry
            .add_repository(repository.path())
            .expect("register repository");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        // Start from the keyboard and save with Enter. Registry normalization
        // trims the value, and focus returns to the row's Rename action.
        tab_until(cx, &rename_label);
        activate_with_key(cx, "enter");
        assert_eq!(
            app_state(&app, cx, |app| app.alias_editor_target),
            Some(record.id)
        );
        assert_focused_label(cx, "Repository alias");
        assert_eq!(
            app.read_with(cx, |app, cx| app.alias_value.read(cx).clone()),
            ""
        );
        cx.simulate_input("  Work notes  ");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, cx| app.alias_value.read(cx).clone()),
            "  Work notes  "
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        let (target, alias, error, status) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.alias_editor_target,
                registry
                    .get_repository(record.id)
                    .expect("read repository")
                    .expect("repository remains saved")
                    .alias,
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert_eq!(target, None);
        assert_eq!(alias, Some("Work notes".to_owned()));
        assert!(error.is_none());
        assert!(status.contains("Saved"));
        assert_eq!(
            app_state(&app, cx, |app| recent_repository_title(
                &app.recent_repositories[0]
            )),
            "Work notes"
        );
        assert_focused_label(cx, &rename_label);

        // Re-entering prefills the saved alias. Cancel discards typed changes
        // and restores focus without updating the registry.
        activate_with_key(cx, "enter");
        assert_focused_label(cx, "Repository alias");
        assert_eq!(
            app.read_with(cx, |app, cx| app.alias_value.read(cx).clone()),
            "Work notes"
        );
        cx.simulate_input("draft");
        cx.run_until_parked();
        tab_until(cx, &cancel_label);
        activate_with_key(cx, "space");
        cx.run_until_parked();
        let (target, alias, error) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.alias_editor_target,
                registry
                    .get_repository(record.id)
                    .expect("read repository")
                    .expect("repository remains saved")
                    .alias,
                app.error.clone(),
            )
        });
        assert_eq!(target, None);
        assert_eq!(alias, Some("Work notes".to_owned()));
        assert!(error.is_none());
        assert_eq!(
            app.read_with(cx, |app, cx| app.alias_value.read(cx).clone()),
            ""
        );
        assert_focused_label(cx, &rename_label);

        // Clear the field and activate Save alias with Space. An empty alias
        // is stored as None and the folder name becomes the display title.
        activate_with_key(cx, "enter");
        assert_focused_label(cx, "Repository alias");
        press_keys(cx, "ctrl-a");
        press_keys(cx, "backspace");
        assert_eq!(
            app.read_with(cx, |app, cx| app.alias_value.read(cx).clone()),
            ""
        );
        tab_until(cx, &save_label);
        activate_with_key(cx, "space");
        cx.run_until_parked();
        let (target, alias, error, status) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.alias_editor_target,
                registry
                    .get_repository(record.id)
                    .expect("read repository")
                    .expect("repository remains saved")
                    .alias,
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert_eq!(target, None);
        assert_eq!(alias, None);
        assert!(error.is_none());
        assert!(status.contains("Cleared"));
        let expected_title = repository
            .path()
            .file_name()
            .expect("temporary repository folder name")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            app_state(&app, cx, |app| recent_repository_title(
                &app.recent_repositories[0]
            )),
            expected_title
        );
        assert_focused_label(cx, &rename_label);
    }

    #[gpui::test]
    async fn browse_repository_folder_uses_native_picker_and_opens_selected_repository_via_gpui(
        cx: &mut TestAppContext,
    ) {
        let repository = GitFixture::new();
        repository.write("notes.txt", "base\n");
        repository.commit("base");
        let path_label = repository.path().to_string_lossy().into_owned();
        let (app, cx) = add_app(cx);
        app.update(cx, |app, cx| {
            app.path_value.update(cx, |value, cx| {
                *value = "keep-this-path".into();
                cx.notify();
            });
            cx.notify();
        });
        cx.run_until_parked();

        tab_until(cx, "Browse for repository folder");
        assert_focused_label(cx, "Browse for repository folder");
        activate_with_key(cx, "enter");
        assert!(cx.did_prompt_for_paths());
        assert!(app_state(&app, cx, |app| app.repository_picker_open));
        let description = {
            let tree = accessibility_tree(cx);
            let nodes = tree["nodes"].as_object().expect("accessibility nodes");
            let node = accessibility_node(nodes, "Browse for repository folder");
            assert_eq!(node["aria"]["role"], "Button");
            node["aria"]["description"]
                .as_str()
                .expect("an open folder chooser should disable Browse with a reason")
                .to_owned()
        };
        assert!(description.contains("folder chooser"));

        // A second activation while the chooser is open must not enqueue a
        // second dialog; one response must clear the pending prompt state.
        activate_with_key(cx, "enter");
        cx.simulate_path_prompt_response(|options| {
            assert!(!options.files);
            assert!(options.directories);
            assert!(!options.multiple);
            assert!(options.prompt.is_some());
            None
        });
        cx.run_until_parked();
        assert!(
            !cx.did_prompt_for_paths(),
            "a second activation must not leave another chooser pending"
        );
        let path_text = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        let (picker_open, repository_open, error, status) = app_state(&app, cx, |app| {
            (
                app.repository_picker_open,
                app.repository.is_some(),
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert!(!picker_open);
        assert!(!repository_open);
        assert!(error.is_none());
        assert_eq!(status, "Folder selection cancelled.");
        assert_eq!(
            path_text, "keep-this-path",
            "cancelling the chooser must leave the typed path untouched"
        );
        assert_focused_label(cx, "Browse for repository folder");

        activate_with_key(cx, "enter");
        assert!(cx.did_prompt_for_paths());
        let selected = repository.path().to_path_buf();
        cx.simulate_path_prompt_response(move |options| {
            assert!(!options.files);
            assert!(options.directories);
            assert!(!options.multiple);
            Some(vec![selected])
        });
        cx.run_until_parked();
        assert_idle(&app, cx);

        let path_text = app.read_with(cx, |app, cx| app.path_value.read(cx).clone());
        let (view, error, picker_open) = app_state(&app, cx, |app| {
            (
                app.repository.clone(),
                app.error.clone(),
                app.repository_picker_open,
            )
        });
        assert!(error.is_none(), "folder selection open failed: {error:?}");
        assert!(!picker_open);
        assert_eq!(path_text, path_label);
        let view = view.expect("selected folder should open");
        assert_same_canonical_path(
            Path::new(&view.root_path),
            repository.path(),
            "the opened view should refer to the selected repository",
        );
        assert_focused_label(cx, "Browse for repository folder");
    }

    #[gpui::test]
    async fn registry_backup_restore_cancel_and_confirm_work_via_gpui(cx: &mut TestAppContext) {
        let state_dir = tempfile::tempdir().expect("tempdir");
        let registry_path = state_dir.path().join("registry.sqlite3");
        let backup_path = state_dir.path().join("registry-backup.sqlite3");
        let repo_a = state_dir.path().join("alpha");
        let repo_b = state_dir.path().join("beta");
        fs::create_dir_all(&repo_a).expect("create alpha repository path");
        fs::create_dir_all(&repo_b).expect("create beta repository path");

        let mut registry = Registry::open(&registry_path).expect("open live registry");
        let a = registry.add_repository(&repo_a).expect("register alpha");
        registry
            .set_repository_alias(a.id, Some("Before backup"))
            .expect("alias alpha");
        registry
            .set_preference("ui.theme", "dark")
            .expect("set theme");
        registry
            .set_preference(REGISTRY_LAST_REPOSITORY_KEY, &a.id.to_string())
            .expect("set last repository");
        let expected_records = registry.list_repositories().expect("snapshot records");
        let (app, cx) = add_app_with_registry(cx, String::new(), Some(registry));

        // Back up through the save dialog started by the welcome action.
        tab_until(cx, "Back up registry");
        activate_with_key(cx, "enter");
        assert!(cx.did_prompt_for_new_path());
        let chosen_backup = backup_path.clone();
        cx.simulate_new_path_selection(move |directory| {
            assert!(
                directory.is_dir(),
                "the save dialog should start in an existing directory"
            );
            Some(chosen_backup)
        });
        cx.run_until_parked();
        assert!(backup_path.is_file());
        let (error, dialog_open, status) = app_state(&app, cx, |app| {
            (
                app.error.clone(),
                app.registry_backup_dialog_open,
                app.status_message.clone(),
            )
        });
        assert!(error.is_none());
        assert!(!dialog_open);
        assert!(status.contains("Saved registry backup"));
        assert_focused_label(cx, "Back up registry");
        let snapshot = Registry::open(&backup_path).expect("reopen backup");
        assert_eq!(
            snapshot
                .get_repository(a.id)
                .expect("read alpha from backup")
                .expect("alpha in backup")
                .alias
                .as_deref(),
            Some("Before backup")
        );
        assert_eq!(
            snapshot
                .get_preference("ui.theme")
                .expect("read theme from backup")
                .as_deref(),
            Some("dark")
        );
        drop(snapshot);

        // Change the live registry so restoration has an observable effect.
        app.update(cx, |app, cx| {
            let registry = app.registry.as_mut().expect("registry is attached");
            let b = registry
                .add_repository(&repo_b)
                .expect("register beta in live registry");
            registry
                .set_repository_alias(b.id, Some("After backup"))
                .expect("alias beta");
            registry
                .set_preference("ui.theme", "light")
                .expect("change theme");
            registry
                .set_preference(REGISTRY_LAST_REPOSITORY_KEY, &b.id.to_string())
                .expect("change last repository");
            app.refresh_recent_repositories()
                .expect("refresh recent list after test mutation");
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(app_state(&app, cx, |app| app.recent_repositories.len()), 2);

        // Select a snapshot, then cancel the explicit overwrite confirmation.
        tab_until(cx, "Restore registry backup");
        activate_with_key(cx, "enter");
        assert!(cx.did_prompt_for_paths());
        let chosen_backup = backup_path.clone();
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.files);
            assert!(!options.directories);
            assert!(!options.multiple);
            Some(vec![chosen_backup])
        });
        cx.run_until_parked();
        assert_eq!(
            app_state(&app, cx, |app| app.pending_registry_restore.clone()),
            Some(backup_path.clone())
        );
        assert!(cx.debug_bounds("registry-restore-confirmation").is_some());
        tab_until(cx, "Cancel registry restore");
        activate_with_key(cx, "space");
        cx.run_until_parked();
        let (pending, records, theme, error) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.pending_registry_restore.clone(),
                registry
                    .list_repositories()
                    .expect("list live repositories"),
                registry
                    .get_preference("ui.theme")
                    .expect("read live theme"),
                app.error.clone(),
            )
        });
        assert_eq!(pending, None);
        assert_eq!(records.len(), 2);
        assert_eq!(theme.as_deref(), Some("light"));
        assert!(error.is_none());
        assert!(cx.debug_bounds("registry-restore-confirmation").is_none());
        assert_focused_label(cx, "Restore registry backup");

        // Select it again and confirm. The live handle returns to the snapshot's
        // records and preferences, and the welcome list is refreshed.
        activate_with_key(cx, "enter");
        assert!(cx.did_prompt_for_paths());
        let chosen_backup = backup_path.clone();
        cx.simulate_path_prompt_response(move |_options| Some(vec![chosen_backup]));
        cx.run_until_parked();
        assert_eq!(
            app_state(&app, cx, |app| app.pending_registry_restore.clone()),
            Some(backup_path.clone())
        );
        tab_until(cx, "Confirm registry restore");
        activate_with_key(cx, "enter");
        cx.run_until_parked();

        let (pending, records, theme, preference, error, status) = app_state(&app, cx, |app| {
            let registry = app.registry.as_ref().expect("registry is attached");
            (
                app.pending_registry_restore.clone(),
                registry
                    .list_repositories()
                    .expect("list restored repositories"),
                registry
                    .get_preference("ui.theme")
                    .expect("read restored theme"),
                registry
                    .get_preference(REGISTRY_LAST_REPOSITORY_KEY)
                    .expect("read restored last repository"),
                app.error.clone(),
                app.status_message.clone(),
            )
        });
        assert_eq!(pending, None);
        assert_eq!(records, expected_records);
        assert_eq!(theme.as_deref(), Some("dark"));
        assert_eq!(preference, Some(a.id.to_string()));
        assert!(error.is_none());
        assert!(status.contains("Restored the registry"));
        assert_eq!(
            app_state(&app, cx, |app| {
                (
                    app.recent_repositories.len(),
                    app.recent_repositories[0].alias.clone(),
                )
            }),
            (1, Some("Before backup".to_owned()))
        );
        assert!(cx.debug_bounds("registry-restore-confirmation").is_none());
        assert_focused_label(cx, "Restore registry backup");
    }
}
