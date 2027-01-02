//! File actions in the app: multi-select, rename / move / trash dialogs,
//! the undo toast, and "Open with".

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::Task;
use iced::keyboard::Modifiers;
use iced::widget::{Id, operation};
use indexmap::IndexSet;
use printdex_core::{
    AssetId, CoreError, LibraryId, Material, ModelId, OpKind, OpState, OpSummary, PrintableFormat,
};

use crate::app::{App, Message, ModelView, Screen};
use crate::apps::{self, Apps};
use crate::i18n::{Arg, t, t_args};

/// How long the undo toast stays.
pub const TOAST: Duration = Duration::from_secs(10);

pub fn rename_field_id() -> Id {
    Id::new("rename-model")
}

/// The confirm dialog on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    Rename {
        id: ModelId,
        name: String,
        error: Option<String>,
    },
    Move {
        ids: Vec<ModelId>,
        names: Vec<String>,
        lib: LibraryId,
        folder: String,
        /// "Storage/Bins" in "Workshop".
        label: String,
        error: Option<String>,
    },
    Trash {
        ids: Vec<ModelId>,
        names: Vec<String>,
        error: Option<String>,
    },
}

#[derive(Default)]
pub struct FilesUi {
    /// Models picked with their checkbox or Ctrl/Shift-click, in click order. Empty means
    /// the selection is just `App::selected`. Change it only through
    /// [`App::set_picked`] and friends, which keep `picked_read_only`.
    pub picked: IndexSet<ModelId>,
    /// Whether a picked model is in a read-only library. Kept when the
    /// selection, the results or the libraries change, so drawing the
    /// selection bar does not walk the selection.
    pub picked_read_only: bool,
    /// The card a plain press went down on: letting go over it opens it.
    /// Leaving the card or dragging it forgets the press.
    pub press: Option<ModelId>,
    /// Where a Shift-click range starts.
    pub anchor: Option<ModelId>,
    pub modifiers: Modifiers,
    pub dialog: Option<Dialog>,
    pub busy: bool,
    /// The last action, offered for undo, with the toast's sequence number.
    pub toast: Option<(OpSummary, u64)>,
    pub(crate) toast_seq: u64,
    /// A short note that replaces the toast (undone, or an error).
    pub note: Option<String>,
    pub apps: Apps,
    /// The Open button's menu.
    pub open_menu: bool,
    /// The Open menu of one sliced file on the model page.
    pub sliced_menu: Option<AssetId>,
    /// A short success note in the toast's place ("PETG set on 12 models").
    pub info: Option<String>,
    /// The selection bar's "Set material" menu.
    pub material_menu: bool,
    /// The selection bar's "Add tag" menu, with the tag being typed.
    pub tag_menu: bool,
    pub tag_input: String,
    /// The selection bar's "Add to collection" menu.
    pub collection_menu: bool,
}

/// Id of the selection bar's tag field.
pub fn bulk_tag_id() -> Id {
    Id::new("bulk-tag")
}

#[derive(Clone, Debug)]
pub enum Fx {
    Modifiers(Modifiers),
    SelectAll,
    /// A card's checkbox: picks or drops it; with Shift, picks up to it.
    Toggle(ModelId),
    ClearSelection,
    AskRename,
    RenameInput(String),
    AskMove,
    MovePicked(Option<PathBuf>),
    AskTrash,
    Confirm,
    Cancel,
    Done(Result<OpSummary, Arc<CoreError>>),
    /// Undo the action in the toast.
    Undo(i64),
    /// Ctrl+Z: undo the newest action.
    UndoLast,
    HideToast(u64),
    ToggleOpenMenu,
    CloseOpenMenu,
    /// Open or close a sliced file's menu.
    ToggleSlicedMenu(AssetId),
    /// Open a sliced file (its path in the library) in the slicer chosen
    /// for 3MF files, or the system default app (`default`).
    OpenSliced(String, bool),
    /// Open the current part (or all parts) with the system default app.
    OpenDefault,
    ChooseApp(PrintableFormat),
    AppChosen(PrintableFormat, Option<PathBuf>),
    ResetApp(PrintableFormat),
    ToggleMaterialMenu,
    /// Set (or with `None` clear) the recipe material of the selection.
    SetMaterial(Option<Material>),
    MaterialSet(Option<Material>, Result<usize, Arc<CoreError>>),
    ToggleTagMenu,
    TagInput(String),
    /// Tag every selected model.
    AddTag(String),
    ToggleCollectionMenu,
    /// Put every selected model in a collection (its id and name).
    AddToCollection(printdex_core::CollectionId, String),
    /// A bulk tag or collection change finished: the note to show.
    Organized(Result<String, Arc<CoreError>>),
}

impl From<Fx> for Message {
    fn from(f: Fx) -> Message {
        Message::Files(f)
    }
}

/// Up to five names, then "and 3 more".
pub fn name_list(names: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut s = names
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > SHOWN {
        s.push_str(&t_args(
            "files-and-more",
            &[("count", Arg::count((names.len() - SHOWN) as u64))],
        ));
    }
    s
}

/// The toast text for a finished action.
pub fn toast_text(op: &OpSummary) -> String {
    let n = op.names.len() as u64;
    let first = op.names.first().cloned().unwrap_or_default();
    let args = [("count", Arg::count(n)), ("name", Arg::str(first))];
    match (op.kind, op.state) {
        (_, OpState::Undone) => t("files-undone"),
        (kind, OpState::Partial) => {
            let args = [
                ("done", Arg::count(n)),
                ("count", Arg::count(op.planned as u64)),
            ];
            match kind {
                OpKind::Rename => t_args("files-renamed-partial", &args),
                OpKind::Move => t_args("files-moved-partial", &args),
                OpKind::Trash if printdex_core::CAN_RESTORE => {
                    t_args("files-trashed-partial", &args)
                }
                OpKind::Trash => t_args("files-trashed-partial-finder", &args),
            }
        }
        (OpKind::Rename, _) => t_args("files-renamed", &args),
        (OpKind::Move, _) => t_args("files-moved", &args),
        (OpKind::Trash, _) if op.undoable => t_args("files-trashed", &args),
        (OpKind::Trash, _) => t_args("files-trashed-finder", &args),
    }
}

/// What trashing says when the system has no trash for the library.
pub fn no_trash_text(library: &str) -> String {
    t_args(
        "files-error-no-trash",
        &[("library", Arg::str(library.to_owned()))],
    )
}

/// A file action error for a dialog, or `None` for one the app shows as a
/// general error.
pub fn error_text(e: &CoreError) -> String {
    match e {
        CoreError::NameInvalid => t("files-error-name"),
        CoreError::NameTaken(name) => {
            t_args("files-error-taken", &[("name", Arg::str(name.clone()))])
        }
        CoreError::HasLinks(_) => t("files-error-has-links"),
        CoreError::TargetOffline => t("files-error-offline"),
        CoreError::LibraryReadOnly(_) => t("files-error-read-only"),
        CoreError::LibraryOffline(_) => t("files-error-source-offline"),
        CoreError::AlreadyScanning(_) => t("files-error-busy"),
        CoreError::TrashUnavailable(_) => t("files-error-trash"),
        CoreError::UndoUnavailable => t("files-error-undo"),
        CoreError::ModelNotFound => t("files-error-gone"),
        _ => t("files-error-other"),
    }
}

impl App {
    /// Whether a library holding any of the action targets was found not
    /// writable by its last scan: Rename, Move and Trash are off then.
    pub fn targets_read_only(&self) -> bool {
        if !matches!(self.screen, Screen::Model(_)) && !self.files.picked.is_empty() {
            return self.files.picked_read_only;
        }
        self.action_targets()
            .iter()
            .filter_map(|id| self.lib_of(*id))
            .any(|l| self.library(l).is_some_and(|l| l.read_only))
    }

    /// The models a file action applies to: the picked set, else the open
    /// model, else the selected card.
    pub fn action_targets(&self) -> Vec<ModelId> {
        if let Screen::Model(id) = self.screen {
            return vec![id];
        }
        if !self.files.picked.is_empty() {
            return self.files.picked.iter().copied().collect();
        }
        self.selected.into_iter().collect()
    }

    /// Whether `id` is part of a multi-selection.
    pub fn picked(&self, id: ModelId) -> bool {
        self.files.picked.contains(&id)
    }

    /// Replaces the multi-selection.
    pub(crate) fn set_picked(&mut self, ids: impl IntoIterator<Item = ModelId>) {
        self.files.picked = ids.into_iter().collect();
        self.sync_picked();
    }

    /// Works out [`FilesUi::picked_read_only`] again: call it when the
    /// selection, the results or the libraries change.
    pub(crate) fn sync_picked(&mut self) {
        let ro: std::collections::HashSet<LibraryId> = self
            .libraries
            .iter()
            .filter(|l| l.read_only)
            .map(|l| l.id)
            .collect();
        self.files.picked_read_only = !ro.is_empty()
            && !self.files.picked.is_empty()
            && self
                .search
                .refs()
                .iter()
                .any(|r| ro.contains(&r.library_id) && self.files.picked.contains(&r.id));
    }

    pub(crate) fn name_of(&self, id: ModelId) -> String {
        if let Some(ModelView::Loaded { detail, .. }) = &self.model
            && detail.id == id
        {
            return detail.name.clone();
        }
        self.search
            .card_of(id)
            .map(|h| h.name.clone())
            .or_else(|| self.queue.board.item(id).map(|i| i.hit.name.clone()))
            .unwrap_or_default()
    }

    fn lib_of(&self, id: ModelId) -> Option<LibraryId> {
        if let Some(ModelView::Loaded { detail, .. }) = &self.model
            && detail.id == id
        {
            return Some(detail.library_id);
        }
        self.search
            .refs()
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.library_id)
    }

    /// A press on card `id`, with the current modifier keys: Ctrl/Cmd
    /// toggles it in the selection, Shift extends from the anchor. A plain
    /// press leaves the selection alone and opens the card when let go.
    pub fn card_press(&mut self, id: ModelId) {
        let m = self.files.modifiers;
        self.files.press = None;
        if m.command() {
            self.toggle_picked(id);
        } else if m.shift() {
            self.pick_range(id);
        } else {
            self.files.anchor = Some(id);
            self.files.press = Some(id);
        }
    }

    fn toggle_picked(&mut self, id: ModelId) {
        // Removing keeps the click order of the others.
        if !self.files.picked.shift_remove(&id) {
            self.files.picked.insert(id);
        }
        self.files.anchor = Some(id);
        self.sync_picked();
    }

    /// Picks everything on show from the anchor to `id`.
    fn pick_range(&mut self, id: ModelId) {
        let anchor = self.files.anchor.or(self.selected).unwrap_or(id);
        let pos = |x: ModelId| self.search.position(x);
        if let (Some(a), Some(b)) = (pos(anchor), pos(id)) {
            let (lo, hi) = (a.min(b), a.max(b));
            // Only models on show: a folded section in between stays out.
            let layout = self.layout();
            let ids: Vec<ModelId> = layout
                .items(0..layout.rows().len())
                .filter(|i| (lo..=hi).contains(i))
                .filter_map(|i| self.search.id(i))
                .collect();
            self.set_picked(ids);
        }
    }

    pub fn on_files(&mut self, msg: Fx) -> Task<Message> {
        let engine = self.engine.clone();
        match msg {
            Fx::Modifiers(m) => {
                self.files.modifiers = m;
                Task::none()
            }
            Fx::Toggle(id) => {
                self.files.press = None;
                if self.files.modifiers.shift() {
                    self.pick_range(id);
                } else {
                    self.toggle_picked(id);
                }
                self.set_selected(Some(id));
                Task::none()
            }
            Fx::SelectAll => {
                if self.screen == Screen::Library {
                    // Every match, not only the cards read so far.
                    let ids: Vec<ModelId> = self.search.refs().iter().map(|r| r.id).collect();
                    self.set_picked(ids);
                }
                Task::none()
            }
            Fx::ClearSelection => {
                self.set_picked([]);
                Task::none()
            }
            Fx::AskRename => {
                if self.targets_read_only() {
                    return Task::none();
                }
                let ids = self.action_targets();
                let [id] = ids.as_slice() else {
                    return Task::none();
                };
                self.files.dialog = Some(Dialog::Rename {
                    id: *id,
                    name: self.name_of(*id),
                    error: None,
                });
                Task::batch([
                    operation::focus(rename_field_id()),
                    operation::select_all(rename_field_id()),
                ])
            }
            Fx::RenameInput(s) => {
                if let Some(Dialog::Rename { name, error, .. }) = &mut self.files.dialog {
                    *name = s;
                    *error = None;
                }
                Task::none()
            }
            Fx::AskMove => {
                if self.targets_read_only() {
                    return Task::none();
                }
                let ids = self.action_targets();
                let Some(first) = ids.first() else {
                    return Task::none();
                };
                let start = self
                    .lib_of(*first)
                    .and_then(|l| self.library(l))
                    .map(|l| l.path.clone());
                Task::perform(
                    async move {
                        let mut d = rfd::AsyncFileDialog::new().set_title(t("files-move-pick"));
                        if let Some(dir) = start {
                            d = d.set_directory(dir);
                        }
                        d.pick_folder().await.map(|h| h.path().to_path_buf())
                    },
                    |p| Message::Files(Fx::MovePicked(p)),
                )
            }
            Fx::MovePicked(None) => Task::none(),
            Fx::MovePicked(Some(path)) => {
                let ids = self.action_targets();
                let names = ids.iter().map(|id| self.name_of(*id)).collect();
                let path = dunce::canonicalize(&path).unwrap_or(path);
                let target = self.libraries.iter().find_map(|l| {
                    let rel = path.strip_prefix(&l.path).ok()?;
                    let parts: Option<Vec<&str>> =
                        rel.components().map(|c| c.as_os_str().to_str()).collect();
                    Some((l, parts?.join("/")))
                });
                self.files.dialog = Some(match target {
                    Some((lib, folder)) => Dialog::Move {
                        ids,
                        names,
                        lib: lib.id,
                        label: if folder.is_empty() {
                            lib.display_name.clone()
                        } else {
                            t_args(
                                "files-move-where",
                                &[
                                    ("folder", Arg::str(folder.clone())),
                                    ("library", Arg::str(lib.display_name.clone())),
                                ],
                            )
                        },
                        folder,
                        // A library the last scan found read-only is named
                        // before Move is pressed, not after (#198).
                        error: lib.read_only.then(|| t("files-error-read-only")),
                    },
                    None => Dialog::Move {
                        ids,
                        names,
                        lib: LibraryId(printdex_core::ids::Uuid::nil()),
                        folder: String::new(),
                        label: path.display().to_string(),
                        error: Some(t("files-error-outside")),
                    },
                });
                Task::none()
            }
            Fx::AskTrash => {
                if self.targets_read_only() {
                    return Task::none();
                }
                let ids = self.action_targets();
                if ids.is_empty() {
                    return Task::none();
                }
                let names = ids.iter().map(|id| self.name_of(*id)).collect();
                self.files.dialog = Some(Dialog::Trash {
                    ids,
                    names,
                    error: None,
                });
                Task::none()
            }
            Fx::Cancel => {
                self.files.dialog = None;
                self.files.open_menu = false;
                self.files.sliced_menu = None;
                self.files.material_menu = false;
                self.files.tag_menu = false;
                self.files.collection_menu = false;
                Task::none()
            }
            Fx::Confirm => {
                let (Some(engine), Some(dialog)) = (engine, self.files.dialog.clone()) else {
                    return Task::none();
                };
                if self.files.busy {
                    return Task::none();
                }
                let job: std::pin::Pin<Box<dyn Future<Output = _> + Send>> = match dialog {
                    Dialog::Rename { id, name, .. } => {
                        Box::pin(async move { engine.rename_model(id, &name).await })
                    }
                    Dialog::Move {
                        ids,
                        lib,
                        folder,
                        error: None,
                        ..
                    } => Box::pin(async move { engine.move_models(&ids, lib, &folder).await }),
                    Dialog::Move { .. } => return Task::none(),
                    Dialog::Trash { ids, .. } => {
                        Box::pin(async move { engine.trash_models(&ids).await })
                    }
                };
                self.files.busy = true;
                Task::perform(async move { job.await.map_err(Arc::new) }, |r| {
                    Message::Files(Fx::Done(r))
                })
            }
            Fx::Done(Ok(_)) => {
                // The engine's FileOpDone brings the toast.
                self.files.busy = false;
                self.files.dialog = None;
                self.set_picked([]);
                Task::none()
            }
            Fx::Done(Err(e)) => {
                self.files.busy = false;
                let mut text = error_text(&e);
                // The library whose folder has no trash; for an older
                // error without one, the first library in the batch.
                if let CoreError::TrashUnavailable(failed) = e.as_ref()
                    && let Some(Dialog::Trash { ids, .. }) = &self.files.dialog
                    && let Some(lib) = failed
                        .or_else(|| ids.iter().find_map(|id| self.lib_of(*id)))
                        .and_then(|l| self.library(l))
                {
                    text = no_trash_text(&lib.display_name);
                }
                match &mut self.files.dialog {
                    Some(
                        Dialog::Rename { error, .. }
                        | Dialog::Move { error, .. }
                        | Dialog::Trash { error, .. },
                    ) => *error = Some(text),
                    None => self.files.note = Some(text),
                }
                Task::none()
            }
            Fx::Undo(op) => {
                self.files.toast = None;
                let Some(engine) = engine else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.undo(op).await.map_err(Arc::new) },
                    |r| Message::Files(Fx::Done(r)),
                )
            }
            Fx::UndoLast => {
                // The queue toast on screen is the newest action: Ctrl+Z
                // takes that back, never an older file change behind it.
                if self.visible_queue_toast().is_some_and(|t| t.undo.is_some()) {
                    return self.update(Message::Queue(crate::queue_ui::Qu::Undo));
                }
                if let Some((op, _)) = &self.files.toast
                    && op.undoable
                {
                    let id = op.id;
                    return self.on_files(Fx::Undo(id));
                }
                let Some(engine) = engine else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        match engine.last_op().await {
                            Ok(Some(op)) => engine.undo(op.id).await.map_err(Arc::new),
                            Ok(None) => Err(Arc::new(CoreError::UndoUnavailable)),
                            Err(e) => Err(Arc::new(e)),
                        }
                    },
                    |r| Message::Files(Fx::Done(r)),
                )
            }
            Fx::HideToast(seq) => {
                if self.files.toast.as_ref().is_some_and(|(_, s)| *s == seq) {
                    self.files.toast = None;
                }
                if self.files.toast.is_none() {
                    self.files.note = None;
                    self.files.info = None;
                }
                Task::none()
            }
            Fx::ToggleMaterialMenu => {
                self.files.material_menu = !self.files.material_menu;
                self.files.tag_menu = false;
                self.files.collection_menu = false;
                Task::none()
            }
            Fx::ToggleTagMenu => {
                self.files.tag_menu = !self.files.tag_menu;
                self.files.material_menu = false;
                self.files.collection_menu = false;
                self.files.tag_input.clear();
                if self.files.tag_menu {
                    operation::focus(bulk_tag_id())
                } else {
                    Task::none()
                }
            }
            Fx::TagInput(s) => {
                self.files.tag_input = s;
                Task::none()
            }
            Fx::AddTag(tag) => {
                let tag = tag.trim().to_owned();
                if tag.is_empty() {
                    return Task::none();
                }
                self.files.tag_menu = false;
                self.files.tag_input.clear();
                let ids = self.action_targets();
                let Some(engine) = engine.filter(|_| !ids.is_empty()) else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        // Counts the models that gained the tag, not the
                        // selection (#222).
                        let n = engine.add_tag_many(&ids, &tag).await?;
                        Ok(tagged_message(n, tag))
                    },
                    |r: Result<String, CoreError>| {
                        Message::Files(Fx::Organized(r.map_err(Arc::new)))
                    },
                )
            }
            Fx::ToggleCollectionMenu => {
                self.files.collection_menu = !self.files.collection_menu;
                self.files.material_menu = false;
                self.files.tag_menu = false;
                Task::none()
            }
            Fx::AddToCollection(collection, name) => {
                self.files.collection_menu = false;
                let ids = self.action_targets();
                let Some(engine) = engine.filter(|_| !ids.is_empty()) else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        for id in &ids {
                            engine.add_to_collection(collection, *id).await?;
                        }
                        Ok(t_args(
                            "files-collected",
                            &[
                                ("count", Arg::count(ids.len() as u64)),
                                ("collection", Arg::str(name)),
                            ],
                        ))
                    },
                    |r: Result<String, CoreError>| {
                        Message::Files(Fx::Organized(r.map_err(Arc::new)))
                    },
                )
            }
            Fx::Organized(result) => {
                self.files.toast = None;
                match result {
                    Ok(text) => {
                        self.files.note = None;
                        self.files.info = Some(text);
                    }
                    Err(e) => {
                        self.files.info = None;
                        self.files.note = Some(error_text(&e));
                    }
                }
                self.files.toast_seq += 1;
                let seq = self.files.toast_seq;
                Task::batch([
                    self.load_lists(),
                    Task::perform(tokio::time::sleep(TOAST), move |()| {
                        Message::Files(Fx::HideToast(seq))
                    }),
                ])
            }
            Fx::SetMaterial(material) => {
                self.files.material_menu = false;
                let ids = self.action_targets();
                let Some(engine) = engine.filter(|_| !ids.is_empty()) else {
                    return Task::none();
                };
                let m = material.clone();
                Task::perform(
                    async move { engine.set_material(&ids, m).await.map_err(Arc::new) },
                    move |r| Message::Files(Fx::MaterialSet(material.clone(), r)),
                )
            }
            Fx::MaterialSet(material, result) => {
                let (text, ok) = match result {
                    Ok(n) => {
                        let n = n as u64;
                        let text = match material {
                            Some(m) => t_args(
                                "files-material-set",
                                &[
                                    ("count", Arg::count(n)),
                                    ("material", Arg::str(m.label().to_owned())),
                                ],
                            ),
                            None => t_args("files-material-cleared", &[("count", Arg::count(n))]),
                        };
                        (text, true)
                    }
                    Err(e) => (error_text(&e), false),
                };
                // A short note in the toast's place; it goes like a toast.
                self.files.toast = None;
                if ok {
                    self.files.note = None;
                    self.files.info = Some(text);
                } else {
                    self.files.info = None;
                    self.files.note = Some(text);
                }
                self.files.toast_seq += 1;
                let seq = self.files.toast_seq;
                Task::perform(tokio::time::sleep(TOAST), move |()| {
                    Message::Files(Fx::HideToast(seq))
                })
            }
            Fx::ToggleOpenMenu => {
                self.files.open_menu = !self.files.open_menu;
                Task::none()
            }
            Fx::CloseOpenMenu => {
                self.files.open_menu = false;
                self.files.sliced_menu = None;
                Task::none()
            }
            Fx::ToggleSlicedMenu(id) => {
                self.files.sliced_menu = (self.files.sliced_menu != Some(id)).then_some(id);
                Task::none()
            }
            Fx::OpenSliced(rel, default) => {
                self.files.sliced_menu = None;
                let Some(path) = self.model_path(&rel) else {
                    return Task::none();
                };
                // A sliced file has no format of its own to choose an app
                // for: the slicer chosen for 3MF files opens it.
                let app = (!default)
                    .then(|| self.files.apps.get(PrintableFormat::ThreeMf))
                    .flatten()
                    .map(std::path::Path::to_path_buf);
                open_files(app, vec![path])
            }
            Fx::OpenDefault => {
                self.files.open_menu = false;
                match self.current_part_path() {
                    Some(path) => self.update(Message::OpenFile(path)),
                    None => Task::none(),
                }
            }
            Fx::ChooseApp(format) => {
                self.files.open_menu = false;
                self.files.sliced_menu = None;
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title(t("apps-choose"))
                            .pick_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    move |p| Message::Files(Fx::AppChosen(format, p)),
                )
            }
            Fx::AppChosen(_, None) => Task::none(),
            Fx::AppChosen(format, Some(app)) => {
                self.files.apps.set(format, Some(app));
                self.save_apps()
            }
            Fx::ResetApp(format) => {
                self.files.apps.set(format, None);
                self.save_apps()
            }
        }
    }

    /// A file action finished (or was undone) in the engine.
    pub fn file_op_done(&mut self, op: OpSummary) -> Task<Message> {
        self.files.toast_seq += 1;
        let seq = self.files.toast_seq;
        self.files.note = None;
        self.files.info = None;
        self.files.toast = Some((op, seq));
        Task::perform(tokio::time::sleep(TOAST), move |()| {
            Message::Files(Fx::HideToast(seq))
        })
    }

    fn save_apps(&self) -> Task<Message> {
        if self.apps_kept {
            tracing::warn!("apps.toml is kept (unreadable, or restored); not saving apps");
            return Task::none();
        }
        let Some(dir) = self.options.config_dir.clone() else {
            return Task::none();
        };
        let apps = self.files.apps.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || apps.save(&dir))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    .map_err(Arc::new)
            },
            Message::SettingsSaved,
        )
    }

    /// The app chosen for the current part's format, if any.
    pub fn open_with(&self) -> Option<&std::path::Path> {
        self.current_part()
            .and_then(|p| self.files.apps.get(p.format))
    }

    /// Opens the current part: in the chosen app, else the system default.
    pub fn open_part(&mut self) -> Task<Message> {
        let Some(path) = self.current_part_path() else {
            return Task::none();
        };
        let app = self.open_with().map(std::path::Path::to_path_buf);
        open_files(app, vec![path])
    }
}

/// Opens `paths`: all of them in one run of `app` when one is chosen,
/// else each in the system's default app for it.
pub(crate) fn open_files(
    app: Option<std::path::PathBuf>,
    paths: Vec<std::path::PathBuf>,
) -> Task<Message> {
    if paths.is_empty() {
        return Task::none();
    }
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || match app {
                Some(app) => apps::open_command(&app, &paths).spawn().map(|_| ()),
                None => paths
                    .iter()
                    .try_for_each(|p| opener::open(p).map_err(std::io::Error::other)),
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)))
            .map_err(Arc::new)
        },
        Message::Launched,
    )
}

/// The toast after tagging: how many models gained `tag`.
fn tagged_message(changed: usize, tag: String) -> String {
    if changed == 0 {
        t_args("files-tagged-none", &[("tag", Arg::str(tag))])
    } else {
        t_args(
            "files-tagged",
            &[
                ("count", Arg::count(changed as u64)),
                ("tag", Arg::str(tag)),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_toast_counts_models_that_changed() {
        assert_eq!(
            tagged_message(2, "pla".into()),
            crate::i18n::t_args(
                "files-tagged",
                &[
                    ("count", crate::i18n::Arg::count(2)),
                    ("tag", crate::i18n::Arg::str("pla"))
                ]
            )
        );
        assert!(tagged_message(0, "pla".into()).contains("already"));
    }

    #[test]
    fn missing_trash_names_the_library() {
        assert_eq!(
            no_trash_text("Prints"),
            "This system has no trash for Prints. Nothing was deleted."
        );
    }

    #[test]
    fn links_across_drives_have_their_own_text() {
        let e = CoreError::HasLinks(std::path::PathBuf::from("Hook"));
        assert_eq!(
            error_text(&e),
            "This folder contains links, which Printdex can't move between drives."
        );
    }
}
