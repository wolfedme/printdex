//! File actions: rename, move and trash whole models, on the user's
//! explicit request, with a journal so the last action can be undone and a
//! crash halfway can be reconciled on the next start.
//!
//! Model file contents are never changed: models are only renamed, moved
//! (renamed, or copied, checked and the original trashed when the target
//! is on another drive) or moved to the system trash.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use crate::db::file_ops::OpRow;
pub use crate::db::file_ops::{How, OpKind, OpState, Step};
use crate::engine::{Engine, ScanGuard};
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::fs::Fs;
use crate::fsx::{self, faults, faults::Op};
use crate::grouping::ModelKind;
use crate::ids::{LibraryId, ModelId};
use crate::sidecar;
use crate::walk::root_readable;

/// A finished (or undone) file action, for the undo toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpSummary {
    /// Journal id; 0 when nothing had to be done.
    pub id: i64,
    pub kind: OpKind,
    pub state: OpState,
    /// The models' names after the action: for a [`OpState::Partial`] one,
    /// only the models that went.
    pub names: Vec<String>,
    /// How many models the action was asked to change.
    pub planned: usize,
    /// Whether [`Engine::undo`] can undo it on this system (a trash can
    /// only be restored programmatically on Linux and Windows).
    pub undoable: bool,
}

impl OpSummary {
    fn of(row: &OpRow) -> OpSummary {
        OpSummary {
            id: row.id,
            kind: row.kind,
            state: row.state,
            names: row.steps.iter().map(|s| s.new_name.clone()).collect(),
            planned: row.planned,
            undoable: matches!(row.state, OpState::Done | OpState::Partial)
                && (row.kind != OpKind::Trash || CAN_RESTORE),
        }
    }

    fn nothing(kind: OpKind) -> OpSummary {
        OpSummary {
            id: 0,
            kind,
            state: OpState::Done,
            names: Vec::new(),
            planned: 0,
            undoable: false,
        }
    }
}

/// Whether trashed files can be put back by Printdex on this system.
pub const CAN_RESTORE: bool = cfg!(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
));

/// Characters no file name may contain on any of the three systems.
/// How long an interrupted file action whose library was offline is left
/// before its library is probed again.
const OFFLINE_OP_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

const FORBIDDEN: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

/// Names Windows reserves, whatever the extension.
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Whether `name` is a file or folder name that works on Linux, macOS and
/// Windows (so a library stays usable from any of them).
pub fn valid_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.ends_with(' ')
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || FORBIDDEN.contains(&c))
        && !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem))
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .fold(root.to_path_buf(), |p, s| p.join(s))
}

fn parent_rel(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn base(rel: &str) -> &str {
    rel.rsplit_once('/').map_or(rel, |(_, name)| name)
}

fn child(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn inside(path: &str, dir: &str) -> bool {
    path == dir || (path.starts_with(dir) && path[dir.len()..].starts_with('/'))
}

/// The other formats of a single-file model at `rel` under `root`: files in
/// the same folder with the same name (ignoring case) and another printable
/// extension, as grouping puts them in one model. Paths relative to the
/// library, sorted. Blocking.
fn companions(root: &Path, rel: &str) -> Vec<String> {
    let own = base(rel);
    let stem = crate::grouping::stem(own).to_lowercase();
    let Ok(dir) = std::fs::read_dir(join_rel(root, parent_rel(rel))) else {
        return Vec::new();
    };
    let mut out: Vec<String> = dir
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name != own
                && crate::grouping::stem(name).to_lowercase() == stem
                && matches!(
                    crate::walk::classify(name),
                    crate::walk::FileKind::Printable(_)
                )
        })
        .map(|name| child(parent_rel(rel), &name))
        .collect();
    out.sort();
    out
}

/// Where companion `other` (beside `from_rel`) goes when its model moves to
/// `to_rel`: next to it, under its name, keeping its own extension.
fn companion_target(other: &str, to_rel: &str) -> String {
    let ext = base(other).rsplit_once('.').map_or("", |(_, e)| e);
    let stem = crate::grouping::stem(base(to_rel));
    child(parent_rel(to_rel), &format!("{stem}.{ext}"))
}

/// Model name for a file or folder name: a single file drops its extension.
fn model_name(file_name: &str, kind: ModelKind) -> String {
    match kind {
        ModelKind::Folder => file_name.to_owned(),
        ModelKind::SingleFile => file_name
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty())
            .map_or(file_name, |(stem, _)| stem)
            .to_owned(),
    }
}

fn io_err(path: &Path, source: io::Error) -> CoreError {
    CoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl Engine {
    /// Renames model `id`'s folder (or file, keeping its extension) to
    /// `new_name`, inside the folder it is in.
    pub async fn rename_model(&self, id: ModelId, new_name: &str) -> Result<OpSummary> {
        let new_name = new_name.trim();
        let d = self.present_model(id).await?;
        let file_name = match d.kind {
            ModelKind::Folder => new_name.to_owned(),
            ModelKind::SingleFile => {
                let ext = base(&d.rel_path).rsplit_once('.').map(|(_, e)| e);
                match ext {
                    Some(ext)
                        if !new_name
                            .to_ascii_lowercase()
                            .ends_with(&format!(".{}", ext.to_ascii_lowercase())) =>
                    {
                        format!("{new_name}.{ext}")
                    }
                    _ => new_name.to_owned(),
                }
            }
        };
        if !valid_name(new_name) || !valid_name(&file_name) {
            return Err(CoreError::NameInvalid);
        }
        let to_rel = child(parent_rel(&d.rel_path), &file_name);
        if to_rel == d.rel_path {
            return Ok(OpSummary::nothing(OpKind::Rename));
        }
        let step = Step {
            model: id,
            kind: d.kind,
            name: d.name.clone(),
            new_name: model_name(&file_name, d.kind),
            from_lib: d.library_id,
            from_rel: d.rel_path.clone(),
            to_lib: d.library_id,
            to_rel,
            how: How::Rename,
        };
        self.execute(OpKind::Rename, vec![step], false).await
    }

    /// Moves models into `folder` (relative to library `to_lib`'s root,
    /// `""` for the root), in the same library or another one.
    pub async fn move_models(
        &self,
        ids: &[ModelId],
        to_lib: LibraryId,
        folder: &str,
    ) -> Result<OpSummary> {
        let folder = folder.trim_matches('/');
        if !folder.is_empty() && !folder.split('/').all(valid_name) {
            return Err(CoreError::NameInvalid);
        }
        self.db.library(to_lib).await?;
        let mut steps = Vec::new();
        for &id in ids {
            let d = self.present_model(id).await?;
            if d.library_id == to_lib && inside(folder, &d.rel_path) {
                // Into itself.
                return Err(CoreError::NameInvalid);
            }
            let to_rel = child(folder, base(&d.rel_path));
            if d.library_id == to_lib && to_rel == d.rel_path {
                continue;
            }
            // Two targets differing only in case would be one file on a
            // case-insensitive drive; refused on every system alike.
            let lower = to_rel.to_lowercase();
            if steps
                .iter()
                .any(|s: &Step| s.to_rel.to_lowercase() == lower)
            {
                return Err(CoreError::NameTaken(base(&to_rel).to_owned()));
            }
            steps.push(Step {
                model: id,
                kind: d.kind,
                name: d.name.clone(),
                new_name: d.name.clone(),
                from_lib: d.library_id,
                from_rel: d.rel_path.clone(),
                to_lib,
                to_rel,
                how: How::Rename,
            });
        }
        self.execute(OpKind::Move, steps, false).await
    }

    /// Moves models to the system trash. Models the user wrote nothing
    /// about are forgotten; the others stay under Missing.
    pub async fn trash_models(&self, ids: &[ModelId]) -> Result<OpSummary> {
        let mut steps = Vec::new();
        for &id in ids {
            let d = self.present_model(id).await?;
            steps.push(Step {
                model: id,
                kind: d.kind,
                name: d.name.clone(),
                new_name: d.name.clone(),
                from_lib: d.library_id,
                from_rel: d.rel_path.clone(),
                to_lib: d.library_id,
                to_rel: d.rel_path.clone(),
                how: How::Trash,
            });
        }
        self.execute(OpKind::Trash, steps, false).await
    }

    /// The newest file action, if it can still be undone.
    pub async fn last_op(&self) -> Result<Option<OpSummary>> {
        Ok(self
            .db
            .last_op()
            .await?
            .map(|r| OpSummary::of(&r))
            .filter(|s| s.undoable))
    }

    /// Undoes file action `op`, which must be the newest one.
    pub async fn undo(&self, op: i64) -> Result<OpSummary> {
        let Some(row) = self.db.last_op().await?.filter(|r| r.id == op) else {
            return Err(CoreError::UndoUnavailable);
        };
        if !OpSummary::of(&row).undoable {
            return Err(CoreError::UndoUnavailable);
        }
        match row.kind {
            OpKind::Rename | OpKind::Move => {
                let back: Vec<Step> = row
                    .steps
                    .iter()
                    .rev()
                    .map(|s| Step {
                        model: s.model,
                        kind: s.kind,
                        name: s.new_name.clone(),
                        new_name: s.name.clone(),
                        from_lib: s.to_lib,
                        from_rel: s.to_rel.clone(),
                        to_lib: s.from_lib,
                        to_rel: s.from_rel.clone(),
                        how: How::Rename,
                    })
                    .collect();
                self.execute(row.kind, back, true).await?;
            }
            OpKind::Trash => self.restore_trashed(&row).await?,
        }
        self.db
            .set_op_state(row.id, OpState::Undone)
            .await
            .map_err(|e| self.db.classify(e))?;
        let summary = OpSummary {
            state: OpState::Undone,
            undoable: false,
            names: row.steps.iter().map(|s| s.name.clone()).collect(),
            ..OpSummary::of(&row)
        };
        let _ = self.events.send(EngineEvent::FileOpDone(summary.clone()));
        Ok(summary)
    }

    /// Finishes or rolls back file actions a crash interrupted, and
    /// settles those a dropped share left with a model apart from its
    /// sidecar (the sidecar joins its model): whatever the disk shows
    /// happened is written to the database. Returns the names of the
    /// models whose action was finished. An action with a library that
    /// can't be read now stays as it is, for a later call. Called on open,
    /// when the monitor sees a library back online, and before each file
    /// action.
    pub async fn reconcile_ops(&self) -> Result<Vec<String>> {
        self.reconcile_ops_with(false).await
    }

    /// [`Engine::reconcile_ops`]; with `skip_recent` (before a file
    /// action), an op whose library was offline in the last
    /// [`OFFLINE_OP_RETRY`] is left without probing it again.
    #[expect(
        clippy::indexing_slicing,
        reason = "roots holds an entry for every library named by the steps, since Engine::roots builds it from those same steps"
    )]
    async fn reconcile_ops_with(&self, skip_recent: bool) -> Result<Vec<String>> {
        // Probed before taking the sidecar gate, each root with the
        // reachability timeout: a hung share counts as offline, and the
        // gate (which every file action and sidecar write needs) is never
        // held while waiting on it. Settling against an offline share would
        // read it as "nothing happened" and forget where the files are.
        let mut ready = Vec::new();
        let now = std::time::Instant::now();
        for op in self.db.planned_ops().await? {
            let recently_offline = skip_recent
                && crate::engine::lock(&self.offline_ops)
                    .get(&op.id)
                    .is_some_and(|seen| now.duration_since(*seen) < OFFLINE_OP_RETRY);
            if recently_offline {
                continue;
            }
            let roots = match self.roots(&op.steps).await {
                Ok(roots) => roots,
                Err(CoreError::LibraryNotFound(lib)) => {
                    tracing::warn!(op = op.id, %lib, "a file action's library was removed; dropping it");
                    self.db.set_op_state(op.id, OpState::Failed).await?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut reachable = true;
            for root in roots.into_values() {
                if crate::engine::folder_status(self.fs.clone(), root).await
                    == crate::engine::LibraryStatus::Offline
                {
                    reachable = false;
                    break;
                }
            }
            if reachable {
                crate::engine::lock(&self.offline_ops).remove(&op.id);
                ready.push(op.id);
            } else {
                crate::engine::lock(&self.offline_ops).insert(op.id, now);
            }
        }
        if ready.is_empty() {
            return Ok(Vec::new());
        }
        let _writes = self.sidecars.hold().await;
        let mut finished = Vec::new();
        // Read again under the gate: another call may have settled them.
        for op in self.db.planned_ops().await? {
            if !ready.contains(&op.id) {
                continue;
            }
            let roots = self.roots(&op.steps).await?;
            let mut applied = 0;
            // Steps whose model is at its target.
            let mut went: Vec<usize> = Vec::new();
            let mut rescans: BTreeMap<LibraryId, Vec<String>> = BTreeMap::new();
            for (seq, s) in op.steps.iter().enumerate() {
                let from = join_rel(&roots[&s.from_lib], &s.from_rel);
                let to = join_rel(&roots[&s.to_lib], &s.to_rel);
                match s.how {
                    How::Trash => {
                        if self.fs.metadata(&from).is_err()
                            && self.fs.metadata(&roots[&s.from_lib]).is_ok()
                        {
                            applied += 1;
                            went.push(seq);
                            finished.push(s.name.clone());
                            rescans
                                .entry(s.from_lib)
                                .or_default()
                                .push(s.from_rel.clone());
                        }
                    }
                    How::Rename | How::Copy => {
                        let sides = (s.kind == ModelKind::SingleFile).then(|| {
                            (
                                sidecar::path_for(&roots[&s.from_lib], &s.from_rel, s.kind),
                                sidecar::path_for(&roots[&s.to_lib], &s.to_rel, s.kind),
                            )
                        });
                        let (how, fs) = (s.how, self.fs.clone());
                        let single = s.kind == ModelKind::SingleFile;
                        let (from_root, to_root) =
                            (roots[&s.from_lib].clone(), roots[&s.to_lib].clone());
                        let (from_rel, to_rel) = (s.from_rel.clone(), s.to_rel.clone());
                        let at_target = tokio::task::spawn_blocking(move || {
                            let at_target = settle_step(&*fs, &from, &to, how, sides);
                            if single {
                                // The part's other formats join the model.
                                let (src, dst) = if at_target {
                                    ((&from_root, &from_rel), (&to_root, &to_rel))
                                } else {
                                    ((&to_root, &to_rel), (&from_root, &from_rel))
                                };
                                settle_formats(src, dst);
                            }
                            at_target
                        })
                        .await
                        .unwrap_or(false);
                        if at_target {
                            self.db
                                .relocate_model(
                                    s.model,
                                    &s.from_rel,
                                    s.to_lib,
                                    &s.to_rel,
                                    &s.new_name,
                                )
                                .await?;
                            applied += 1;
                            went.push(seq);
                            finished.push(s.new_name.clone());
                        }
                    }
                }
            }
            if applied == 0 {
                // Nothing seen at the target may just be a share that
                // dropped after the probe: then nothing is decided, and
                // the op stays Planned for a later call.
                let mut offline = false;
                for root in roots.values() {
                    if crate::engine::folder_status(self.fs.clone(), root.clone()).await
                        == crate::engine::LibraryStatus::Offline
                    {
                        offline = true;
                        break;
                    }
                }
                if offline {
                    tracing::info!(
                        op = op.id,
                        "a library went offline while settling a file action; left for later"
                    );
                    continue;
                }
            }
            // Some models went and some didn't: only those that went stay
            // in the journal, for undo (#198).
            if applied == 0 {
                self.db.set_op_state(op.id, OpState::Failed).await?;
            } else if applied < op.steps.len() || op.steps.len() < op.planned {
                self.db
                    .keep_stuck_steps(op.id, &went, OpState::Partial)
                    .await?;
            } else {
                self.db.set_op_state(op.id, OpState::Done).await?;
            }
            for (lib, paths) in rescans {
                let _ = self
                    .rescan_paths(lib, paths, tokio_util::sync::CancellationToken::new())
                    .await;
            }
        }
        if !finished.is_empty() {
            tracing::info!(
                ?finished,
                "finished file actions a crash or a dropped share interrupted"
            );
        }
        Ok(finished)
    }

    async fn present_model(&self, id: ModelId) -> Result<crate::db::ModelDetail> {
        self.db
            .model_detail(id)
            .await?
            .filter(|d| d.missing_since.is_none())
            .ok_or(CoreError::ModelNotFound)
    }

    async fn roots(&self, steps: &[Step]) -> Result<HashMap<LibraryId, PathBuf>> {
        let mut roots = HashMap::new();
        for s in steps {
            for lib in [s.from_lib, s.to_lib] {
                if let std::collections::hash_map::Entry::Vacant(e) = roots.entry(lib) {
                    e.insert(self.db.library(lib).await?.path);
                }
            }
        }
        Ok(roots)
    }

    /// Checks, journals and performs `steps`, then moves the rows. With
    /// `reverse`, the new journal entry is an undo (not undoable itself).
    /// A full disk, under the models or the database, is
    /// [`CoreError::DiskFull`].
    async fn execute(&self, kind: OpKind, steps: Vec<Step>, reverse: bool) -> Result<OpSummary> {
        // A model a dropped share left apart from its sidecar is settled
        // first, so this action can't strand the sidecar for good.
        if !self.db.planned_ops().await?.is_empty()
            && let Err(e) = self.reconcile_ops_with(true).await
        {
            tracing::warn!(error = %e, "could not settle earlier file actions");
        }
        self.execute_steps(kind, steps, reverse)
            .await
            .map_err(|e| self.db.classify(e))
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "roots holds an entry for every library named by the steps, since Engine::roots builds it from those same steps; step indexes come from enumerating steps or work (built from steps), libs is non-empty because steps is, and online holds an entry for every library in libs"
    )]
    async fn execute_steps(
        &self,
        kind: OpKind,
        steps: Vec<Step>,
        reverse: bool,
    ) -> Result<OpSummary> {
        if steps.is_empty() {
            return Ok(OpSummary::nothing(kind));
        }
        let roots = self.roots(&steps).await?;
        let mut libs: Vec<LibraryId> = roots.keys().copied().collect();
        libs.sort();
        // A library the last scan found not writable: nothing is touched.
        for lib in &libs {
            if self.db.library(*lib).await?.read_only {
                return Err(CoreError::LibraryReadOnly(*lib));
            }
        }
        // Each root is probed with the reachability timeout before the
        // sidecar gate is taken: a hung share counts as offline, and the
        // gate (which every file action and sidecar write needs) is never
        // held while waiting on it. The synchronous checks below then only
        // touch roots that were just seen answering.
        let mut online = HashMap::new();
        for lib in &libs {
            let status = crate::engine::folder_status(self.fs.clone(), roots[lib].clone()).await;
            online.insert(*lib, status != crate::engine::LibraryStatus::Offline);
        }
        for s in &steps {
            if !online[&s.from_lib] {
                return Err(CoreError::LibraryOffline(roots[&s.from_lib].clone()));
            }
            if s.how != How::Trash && !online[&s.to_lib] {
                return Err(CoreError::TargetOffline);
            }
        }
        let mut guards: Vec<ScanGuard<'_>> = Vec::new();
        for lib in &libs {
            guards.push(self.claim(*lib)?);
        }
        // No sidecar write may land at a path a model is leaving; held
        // until the rows point at the new paths.
        let writes = self.sidecars.hold().await;

        // Check everything before touching anything.
        for s in &steps {
            let from_root = &roots[&s.from_lib];
            if !root_readable(&*self.fs, from_root) {
                return Err(CoreError::LibraryOffline(from_root.clone()));
            }
            if self.fs.metadata(&join_rel(from_root, &s.from_rel)).is_err() {
                return Err(CoreError::ModelNotFound);
            }
            if s.how == How::Trash {
                continue;
            }
            if !root_readable(&*self.fs, &roots[&s.to_lib]) {
                return Err(CoreError::TargetOffline);
            }
            let case_only =
                s.from_lib == s.to_lib && s.from_rel.to_lowercase() == s.to_rel.to_lowercase();
            let taken = (!case_only
                && self
                    .fs
                    .metadata(&join_rel(&roots[&s.to_lib], &s.to_rel))
                    .is_ok())
                || self.db.path_taken(s.to_lib, &s.to_rel, s.model).await?;
            if taken {
                return Err(CoreError::NameTaken(base(&s.to_rel).to_owned()));
            }
            // A single file's sidecar moves with it and must not land on
            // another one.
            if s.kind == ModelKind::SingleFile && !case_only {
                let side_from = sidecar::path_for(from_root, &s.from_rel, s.kind);
                let side_to = sidecar::path_for(&roots[&s.to_lib], &s.to_rel, s.kind);
                if self.fs.metadata(&side_from).is_ok() && self.fs.metadata(&side_to).is_ok() {
                    return Err(CoreError::NameTaken(file_name(&side_to)));
                }
                // Nor may its other formats land on anything.
                let (root, rel) = (from_root.clone(), s.from_rel.clone());
                let others = tokio::task::spawn_blocking(move || companions(&root, &rel))
                    .await
                    .unwrap_or_default();
                for other in others {
                    let target = companion_target(&other, &s.to_rel);
                    if self
                        .fs
                        .metadata(&join_rel(&roots[&s.to_lib], &target))
                        .is_ok()
                    {
                        return Err(CoreError::NameTaken(base(&target).to_owned()));
                    }
                }
            }
        }

        let op = self.db.insert_op(kind, &steps).await?;
        let work = steps.clone();
        let work_roots = roots.clone();
        let (handle, db) = (tokio::runtime::Handle::current(), self.db.clone());
        let outcome = tokio::task::spawn_blocking(move || {
            let mut done: Vec<How> = Vec::new();
            // Folders this action made for its targets, removed again
            // (when still empty) if it rolls back.
            let mut created: Vec<PathBuf> = Vec::new();
            for (i, s) in work.iter().enumerate() {
                // Journaled before a copy starts, so that after a crash
                // `reconcile_ops` knows a copy at the target is ours.
                let journal_copy = || {
                    handle
                        .block_on(db.set_step_how(op, i, How::Copy))
                        .map_err(|e| match db.classify(e) {
                            CoreError::DiskFull(path) => {
                                io::Error::new(io::ErrorKind::StorageFull, DatabaseFull(path))
                            }
                            e => io::Error::other(e.to_string()),
                        })
                };
                match do_step(
                    &work_roots[&s.from_lib],
                    &work_roots[&s.to_lib],
                    s,
                    &journal_copy,
                    &mut created,
                ) {
                    Ok(how) => done.push(how),
                    Err(f) => {
                        // A step stuck in `do_step` itself is a model whose
                        // sidecar could not follow it: they are apart.
                        let mut stuck: Vec<(usize, How, bool)> =
                            f.stuck.map(|h| (i, h, true)).into_iter().collect();
                        // Put back what was already done, newest first.
                        for (j, (s, how)) in work.iter().zip(&done).enumerate().rev() {
                            if let Err(apart) =
                                undo_step(&work_roots[&s.from_lib], &work_roots[&s.to_lib], s, *how)
                            {
                                stuck.push((j, *how, apart));
                            }
                        }
                        remove_empty_dirs(&created);
                        return Err((i, f.path, f.err, stuck));
                    }
                }
            }
            Ok(done)
        })
        .await
        .map_err(|e| io_err(&roots[&libs[0]], io::Error::other(e.to_string())))?;
        let done = match outcome {
            Ok(done) => done,
            Err((i, path, e, stuck)) => {
                // Steps that could not be put back stay where they went; the
                // database follows the disk.
                for (j, how, _) in &stuck {
                    let s = &steps[*j];
                    if *how != s.how {
                        self.db.set_step_how(op, *j, *how).await?;
                    }
                    self.db
                        .relocate_model(s.model, &s.from_rel, s.to_lib, &s.to_rel, &s.new_name)
                        .await?;
                }
                if stuck.is_empty() {
                    self.db.set_op_state(op, OpState::Failed).await?;
                    tracing::warn!(path = %path.display(), error = %e, "file action failed; undone");
                } else {
                    // What could not be put back (say, the share dropped
                    // mid-move) stays where it went: the action is Partial
                    // and undoable, for when it is back. A model apart from
                    // its sidecar keeps the action Planned, so
                    // `reconcile_ops` brings the sidecar to it as soon as the
                    // library is reachable (on open, when the monitor sees it
                    // back online, or before the next file action); it then
                    // becomes Partial and undoable.
                    let mut seqs: Vec<usize> = stuck.iter().map(|(j, _, _)| *j).collect();
                    seqs.sort_unstable();
                    let planned = stuck.iter().any(|(_, _, apart)| *apart);
                    let state = if planned {
                        OpState::Planned
                    } else {
                        OpState::Partial
                    };
                    self.db.keep_stuck_steps(op, &seqs, state).await?;
                    if !reverse {
                        // The error says why it stopped; the toast says
                        // what went, and offers to put it back (#198).
                        let _ = self.events.send(EngineEvent::FileOpDone(OpSummary {
                            id: op,
                            kind,
                            state: OpState::Partial,
                            names: seqs.iter().map(|j| steps[*j].new_name.clone()).collect(),
                            planned: steps.len(),
                            undoable: !planned && (kind != OpKind::Trash || CAN_RESTORE),
                        }));
                    }
                    tracing::error!(
                        path = %path.display(),
                        error = %e,
                        stuck = stuck.len(),
                        "file action failed; some models could not be put back and stay at their new place"
                    );
                    let _ = self.events.send(EngineEvent::OrganizeChanged);
                }
                // A trash that stopped halfway may have taken the sidecar
                // (it goes first) and left the model: write it again from
                // the database (#154 F2).
                if steps[i].how == How::Trash
                    && steps[i].kind == ModelKind::SingleFile
                    && self.db.library(steps[i].from_lib).await?.sidecar_enabled
                {
                    self.sidecars.queue(steps[i].model);
                }
                // Trashed files that could not come back from the trash
                // (macOS has no restore), and whatever of the failed step
                // went: the scan brings the database to the disk (#154 F3).
                if steps[i].how == How::Trash {
                    let mut by_lib: BTreeMap<LibraryId, Vec<String>> = BTreeMap::new();
                    for j in stuck.iter().map(|(j, _, _)| *j).chain([i]) {
                        by_lib
                            .entry(steps[j].from_lib)
                            .or_default()
                            .push(steps[j].from_rel.clone());
                    }
                    drop(writes);
                    drop(guards);
                    for (lib, paths) in by_lib {
                        if let Err(err) = self
                            .rescan_paths(lib, paths, tokio_util::sync::CancellationToken::new())
                            .await
                        {
                            tracing::warn!(error = %err, "could not rescan after a failed trash");
                        }
                    }
                }
                return Err(step_error(&path, e, &steps[i]));
            }
        };
        for (seq, how) in done.iter().enumerate() {
            if *how != steps[seq].how {
                self.db.set_step_how(op, seq, *how).await?;
            }
        }
        for s in &steps {
            if s.how != How::Trash {
                self.db
                    .relocate_model(s.model, &s.from_rel, s.to_lib, &s.to_rel, &s.new_name)
                    .await?;
                if self.db.library(s.to_lib).await?.sidecar_enabled {
                    self.sidecars.queue(s.model);
                }
            }
        }
        self.db
            .set_op_state(
                op,
                if reverse {
                    OpState::Undone
                } else {
                    OpState::Done
                },
            )
            .await?;
        drop(writes);
        drop(guards);

        if kind == OpKind::Trash {
            self.after_trash(&steps).await?;
        }
        let summary = OpSummary {
            id: op,
            kind,
            state: OpState::Done,
            names: steps.iter().map(|s| s.new_name.clone()).collect(),
            planned: steps.len(),
            undoable: !reverse && (kind != OpKind::Trash || CAN_RESTORE),
        };
        if !reverse {
            let _ = self.events.send(EngineEvent::FileOpDone(summary.clone()));
        }
        let _ = self.events.send(EngineEvent::OrganizeChanged);
        Ok(summary)
    }

    /// After trashing: the scan marks the models missing; those without
    /// user data are then forgotten.
    async fn after_trash(&self, steps: &[Step]) -> Result<()> {
        let mut by_lib: BTreeMap<LibraryId, Vec<String>> = BTreeMap::new();
        for s in steps {
            by_lib
                .entry(s.from_lib)
                .or_default()
                .push(s.from_rel.clone());
        }
        for (lib, paths) in by_lib {
            self.rescan_paths(lib, paths, tokio_util::sync::CancellationToken::new())
                .await?;
        }
        for s in steps {
            if !self.db.has_user_data(s.model).await? {
                self.db.forget_model(s.model).await?;
                let _ = self.events.send(EngineEvent::ModelForgotten(s.model));
            }
        }
        Ok(())
    }

    /// Puts the files of a trash action back and rescans them.
    #[expect(
        clippy::indexing_slicing,
        reason = "roots holds an entry for every library named by the steps, since Engine::roots builds it from those same steps"
    )]
    async fn restore_trashed(&self, row: &OpRow) -> Result<()> {
        let roots = self.roots(&row.steps).await?;
        let paths: Vec<PathBuf> = row
            .steps
            .iter()
            .flat_map(|s| {
                let root = &roots[&s.from_lib];
                let mut v = vec![join_rel(root, &s.from_rel)];
                if s.kind == ModelKind::SingleFile {
                    v.push(sidecar::path_for(root, &s.from_rel, s.kind));
                }
                v
            })
            .collect();
        // A single file's other formats were trashed with it.
        let formats: Vec<PathBuf> = row
            .steps
            .iter()
            .filter(|s| s.kind == ModelKind::SingleFile)
            .map(|s| join_rel(&roots[&s.from_lib], &s.from_rel))
            .collect();
        tokio::task::spawn_blocking(move || restore_with_formats(&paths, &formats))
            .await
            .map_err(|_| CoreError::TrashUnavailable(None))??;
        let mut by_lib: BTreeMap<LibraryId, Vec<String>> = BTreeMap::new();
        for s in &row.steps {
            by_lib
                .entry(s.from_lib)
                .or_default()
                .push(s.from_rel.clone());
        }
        for (lib, paths) in by_lib {
            self.rescan_paths(lib, paths, tokio_util::sync::CancellationToken::new())
                .await?;
        }
        Ok(())
    }
}

/// Restores the newest trashed copy of each of `paths`.
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
fn restore(paths: &[PathBuf]) -> Result<()> {
    restore_with_formats(paths, &[])
}

/// [`restore`], plus for each of `files` the other formats of its part
/// (same folder, same name, another printable extension) trashed within a
/// minute of it.
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
fn restore_with_formats(paths: &[PathBuf], files: &[PathBuf]) -> Result<()> {
    // Safe because listing the trash changes nothing.
    let items = trash::os_limited::list().map_err(|_| CoreError::TrashUnavailable(None))?;
    let newest = |p: &Path| {
        items
            .iter()
            .filter(|i| i.original_path() == p)
            .max_by_key(|i| i.time_deleted)
    };
    let mut pick = Vec::new();
    for p in paths {
        if let Some(item) = newest(p) {
            pick.push(item.clone());
        }
    }
    for f in files {
        let Some(own) = newest(f) else { continue };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(own_name) = name(f) else { continue };
        let stem = crate::grouping::stem(&own_name).to_lowercase();
        let mut others: Vec<PathBuf> = items
            .iter()
            .map(trash::TrashItem::original_path)
            .filter(|p| {
                p != f
                    && p.parent() == f.parent()
                    && name(p).is_some_and(|n| {
                        crate::grouping::stem(&n).to_lowercase() == stem
                            && matches!(
                                crate::walk::classify(&n),
                                crate::walk::FileKind::Printable(_)
                            )
                    })
            })
            .collect();
        others.sort();
        others.dedup();
        for p in others {
            if let Some(item) =
                newest(&p).filter(|i| (i.time_deleted - own.time_deleted).abs() <= 60)
            {
                pick.push(item.clone());
            }
        }
    }
    if pick.is_empty() {
        return Err(CoreError::UndoUnavailable);
    }
    // Safe because restore_all claims each name with create_new first and stops at a taken one.
    trash::os_limited::restore_all(pick).map_err(|e| match e {
        trash::Error::RestoreCollision { path, .. } => CoreError::NameTaken(
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        _ => CoreError::UndoUnavailable,
    })
}

#[cfg(not(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
fn restore(_paths: &[PathBuf]) -> Result<()> {
    Err(CoreError::UndoUnavailable)
}

#[cfg(not(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
fn restore_with_formats(_paths: &[PathBuf], _files: &[PathBuf]) -> Result<()> {
    Err(CoreError::UndoUnavailable)
}

/// Why a step failed: the path and the error, and, when the model could
/// not be put back, how it now sits at its target.
struct StepFailure {
    path: PathBuf,
    err: io::Error,
    stuck: Option<How>,
}

impl From<(PathBuf, io::Error)> for StepFailure {
    fn from((path, err): (PathBuf, io::Error)) -> StepFailure {
        StepFailure {
            path,
            err,
            stuck: None,
        }
    }
}

/// The database (this file) could not journal a step: its disk is full.
#[derive(Debug)]
struct DatabaseFull(PathBuf);

impl std::fmt::Display for DatabaseFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the disk holding {} is full", self.0.display())
    }
}

impl std::error::Error for DatabaseFull {}

/// The error for a failed step: a taken name, links that can't be copied
/// between drives, a full disk, or the I/O error.
fn step_error(path: &Path, e: io::Error, s: &Step) -> CoreError {
    if let Some(DatabaseFull(db)) = e.get_ref().and_then(|r| r.downcast_ref::<DatabaseFull>()) {
        return CoreError::DiskFull(db.clone());
    }
    if fsx::is_storage_full(&e) {
        return CoreError::DiskFull(path.parent().unwrap_or(path).to_path_buf());
    }
    // Only a refused trash step says the system has no trash.
    if s.how == How::Trash && e.kind() == io::ErrorKind::Unsupported {
        return CoreError::TrashUnavailable(Some(s.from_lib));
    }
    match e.kind() {
        io::ErrorKind::AlreadyExists => CoreError::NameTaken(path.file_name().map_or_else(
            || base(&s.to_rel).to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )),
        _ if fsx::is_links_error(&e) => CoreError::HasLinks(path.to_path_buf()),
        _ => io_err(path, e),
    }
}

/// The I/O error for a failed trash call. Only what positively means "no
/// trash here" is `Unsupported`, which [`step_error`] turns into
/// [`CoreError::TrashUnavailable`]:
/// - `Unknown` from the freedesktop code that finds no usable trash: no
///   "home trash" folder (or it is not a directory), neither `XDG_DATA_HOME`
///   nor `HOME` set, or no mount points to look for a trash on;
/// - `FileSystem` (freedesktop) whose source is `NotFound` on a path that is
///   not one of `items` (nor inside one): the trash folder could not be
///   created or reached. On an item, it is a plain `NotFound`: the item
///   vanished.
///
/// The `Unknown` descriptions are matched by substring and pinned to trash
/// 5.4.0 (freedesktop.rs: `trash_folders`, `eval_trash_folders`,
/// `home_trash`, `get_mount_points`); they are inline literals there, so
/// there is nothing to test them against. Recheck them when the crate is
/// upgraded.
///
/// Everything else keeps its own kind: a `FileSystem` source's kind (a full
/// disk is `StorageFull`, so it becomes [`CoreError::DiskFull`]; a refused
/// permission stays `PermissionDenied`), a vanished item is `NotFound`, and
/// Windows shell codes in `Os` are mapped by [`os_error_kind`]; any other
/// error (other `Os`, other `Unknown`, root, path and string errors) is
/// `Other`.
#[cfg(all(
    unix,
    not(target_os = "macos"),
    not(target_os = "ios"),
    not(target_os = "android")
))]
fn file_system_kind(e: &trash::Error, items: &[PathBuf]) -> Option<io::ErrorKind> {
    // `FileSystem` exists with the crate's default `freedesktop` feature,
    // which the workspace keeps on.
    match e {
        // trash 5.4.0 reports a vanished item (its `symlink_metadata`, the
        // move into the trash) as `FileSystem { path: item, NotFound }`:
        // that is a missing file, not a missing trash.
        trash::Error::FileSystem { path, source }
            if source.kind() == io::ErrorKind::NotFound
                && items.iter().any(|i| path.starts_with(i)) =>
        {
            Some(io::ErrorKind::NotFound)
        }
        trash::Error::FileSystem { source, .. } => Some(match source.kind() {
            io::ErrorKind::NotFound => io::ErrorKind::Unsupported,
            k => k,
        }),
        _ => None,
    }
}

#[cfg(not(all(
    unix,
    not(target_os = "macos"),
    not(target_os = "ios"),
    not(target_os = "android")
)))]
fn file_system_kind(_: &trash::Error, _: &[PathBuf]) -> Option<io::ErrorKind> {
    None
}

/// What a Windows shell HRESULT from trash's `Error::Os` means, for the
/// ones Printdex tells apart (values from `windows::Win32::UI::Shell`,
/// reported by trash 5.4.0's `windows.rs` per failed item). A drive or
/// share without a Recycle Bin is `Unsupported`: with `FOF_WANTNUKEWARNING`
/// and no UI, Windows skips the item instead of deleting it for good.
fn os_error_kind(code: i32) -> Option<io::ErrorKind> {
    const RECYCLE_FORCE_NUKE: u32 = 0x8027_0036;
    const RECYCLE_BIN_NOT_FOUND: u32 = 0x8027_003A;
    const DISK_FULL: u32 = 0x8027_0032;
    const DISK_FULL_CLEAN: u32 = 0x8027_0033;
    match u32::from_ne_bytes(code.to_ne_bytes()) {
        RECYCLE_FORCE_NUKE | RECYCLE_BIN_NOT_FOUND => Some(io::ErrorKind::Unsupported),
        DISK_FULL | DISK_FULL_CLEAN => Some(io::ErrorKind::StorageFull),
        _ => None,
    }
}

fn trash_error(e: trash::Error, items: &[PathBuf]) -> io::Error {
    if let trash::Error::CouldNotAccess { .. } = e {
        return io::Error::new(io::ErrorKind::NotFound, e);
    }
    if let trash::Error::Os { code, .. } = e
        && let Some(kind) = os_error_kind(code)
    {
        return io::Error::new(kind, e);
    }
    if let Some(kind) = file_system_kind(&e, items) {
        return io::Error::new(kind, e);
    }
    if let trash::Error::Unknown { description } = &e {
        const NO_TRASH: [&str; 4] = [
            "'home trash'",
            "XDG_DATA_HOME",
            "mount point",
            "/proc/mounts",
        ];
        if NO_TRASH.iter().any(|m| description.contains(m)) {
            return io::Error::new(io::ErrorKind::Unsupported, e);
        }
    }
    io::Error::other(e.to_string())
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Does one step on disk. Returns how it was done. On failure the step is
/// undone, unless putting it back failed too (`stuck`).
fn do_step(
    from_root: &Path,
    to_root: &Path,
    s: &Step,
    journal_copy: &dyn Fn() -> io::Result<()>,
    created: &mut Vec<PathBuf>,
) -> Result<How, StepFailure> {
    let from = join_rel(from_root, &s.from_rel);
    let side_from = (s.kind == ModelKind::SingleFile)
        .then(|| sidecar::path_for(from_root, &s.from_rel, s.kind))
        .filter(|p| p.exists());
    if s.how == How::Trash {
        // The sidecar first: if trashing stops halfway, the model is still
        // in place (its data is in the database, and the sidecar in the
        // trash), never the other way round.
        let mut all: Vec<PathBuf> = side_from.into_iter().collect();
        // Then the part's other formats, the model's own file last.
        all.extend(
            companions(from_root, &s.from_rel)
                .iter()
                .map(|c| join_rel(from_root, c)),
        );
        all.push(from.clone());
        // Checked one by one, then trashed together in this order; a
        // test's `Instead` takes a path out of the batch.
        let mut real = Vec::new();
        for p in &all {
            faults::perform(Op::Trash, p, || {
                real.push(p.clone());
                Ok(())
            })
            .map_err(|e| (p.clone(), e))?;
        }
        if !real.is_empty() {
            // Safe because the trash keeps them and the step is journaled (undo restores them).
            trash::delete_all(&real).map_err(|e| (from.clone(), trash_error(e, &real)))?;
        }
        return Ok(How::Trash);
    }
    let to = join_rel(to_root, &s.to_rel);
    if let Some(parent) = to.parent() {
        // Note which folders are new before making them, deepest last.
        let mut missing: Vec<PathBuf> = parent
            .ancestors()
            .take_while(|a| a.starts_with(to_root) && *a != to_root && !a.exists())
            .map(Path::to_path_buf)
            .collect();
        missing.reverse();
        std::fs::create_dir_all(parent).map_err(|e| (parent.to_path_buf(), e))?;
        created.extend(missing);
    }
    let others: Vec<(PathBuf, PathBuf)> = if s.kind == ModelKind::SingleFile {
        companions(from_root, &s.from_rel)
            .iter()
            .map(|c| {
                (
                    join_rel(from_root, c),
                    join_rel(to_root, &companion_target(c, &s.to_rel)),
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let how = move_path(&from, &to, journal_copy)?;
    if let Some(side) = side_from {
        let side_to = sidecar::path_for(to_root, &s.to_rel, s.kind);
        // The sidecar stays next to its model: if it can't follow, the
        // model goes back.
        if let Err((path, err)) = move_path(&side, &side_to, &no_journal) {
            let stuck = match put_back(&from, &to, how) {
                Ok(()) => None,
                Err(e) => {
                    tracing::error!(from = %to.display(), to = %from.display(), error = %e.1, "could not put a model back after its sidecar failed to move");
                    Some(how)
                }
            };
            return Err(StepFailure { path, err, stuck });
        }
    }
    // The part's other formats follow; if one can't, everything goes back.
    let mut moved: Vec<(&PathBuf, &PathBuf, How)> = Vec::new();
    for (other_from, other_to) in &others {
        match move_path(other_from, other_to, journal_copy) {
            Ok(h) => moved.push((other_from, other_to, h)),
            Err((path, err)) => {
                let mut stuck = None;
                for (f, t, h) in moved.iter().rev() {
                    if let Err(e) = put_back(f, t, *h) {
                        tracing::error!(from = %t.display(), to = %f.display(), error = %e.1, "could not put a part's other format back");
                        stuck = Some(how);
                    }
                }
                let side_back = sidecar::path_for(to_root, &s.to_rel, s.kind);
                if s.kind == ModelKind::SingleFile && side_back.exists() {
                    let side_home = sidecar::path_for(from_root, &s.from_rel, s.kind);
                    if let Err(e) = move_path(&side_back, &side_home, &no_journal) {
                        tracing::error!(path = %side_back.display(), error = %e.1, "could not put a sidecar back");
                        stuck = Some(how);
                    }
                }
                if stuck.is_none()
                    && let Err(e) = put_back(&from, &to, how)
                {
                    tracing::error!(from = %to.display(), to = %from.display(), error = %e.1, "could not put a model back after its other format failed to move");
                    stuck = Some(how);
                }
                return Err(StepFailure { path, err, stuck });
            }
        }
    }
    Ok(how)
}

fn no_journal() -> io::Result<()> {
    Ok(())
}

/// Moves `from` to `to` without ever replacing anything: a no-replace
/// rename, or, when they are on different drives, a verified copy and then
/// `from` to the trash. If trashing fails the copy is removed again.
/// `journal_copy` runs before a copy starts; if it fails nothing is copied.
fn move_path(
    from: &Path,
    to: &Path,
    journal_copy: &dyn Fn() -> io::Result<()>,
) -> Result<How, (PathBuf, io::Error)> {
    match fsx::rename_no_replace(from, to) {
        Ok(()) => Ok(How::Rename),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            journal_copy().map_err(|e| (from.to_path_buf(), e))?;
            // On failure the copy removes only what it created.
            fsx::copy_tree_verified(from, to).map_err(|e| {
                let at = if fsx::is_links_error(&e) { from } else { to };
                (at.to_path_buf(), e)
            })?;
            if let Err(e) = trash_path(from) {
                if let Err(rm) = remove_path(to) {
                    tracing::error!(path = %to.display(), error = %rm, "could not remove a copy after the original could not be trashed; it is in both places");
                }
                return Err((from.to_path_buf(), e));
            }
            Ok(How::Copy)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err((to.to_path_buf(), e)),
        Err(e) => Err((from.to_path_buf(), e)),
    }
}

/// Puts a model moved `from` → `to` (done `how`) back at `from`, never
/// replacing anything there.
fn put_back(from: &Path, to: &Path, how: How) -> Result<(), (PathBuf, io::Error)> {
    match how {
        How::Rename => move_path(to, from, &no_journal).map(|_| ()),
        // `to` is our verified copy; the original is in the trash.
        How::Copy => {
            fsx::copy_tree_verified(to, from).map_err(|e| (from.to_path_buf(), e))?;
            if let Err(e) = remove_path(to) {
                // Keep it in one place. If `to` is still whole, drop the copy
                // just made instead; if the removal got partway, `from` is
                // the only complete copy and stays.
                if matches!(fsx::copy_state(from, to), Ok(fsx::CopyState::Complete)) {
                    if let Err(rm) = remove_path(from) {
                        tracing::error!(path = %from.display(), error = %rm, "could not remove a copy; it is in both places");
                    }
                    return Err((to.to_path_buf(), e));
                }
                tracing::error!(path = %to.display(), error = %e, "put a model back, but part of its copy is left behind");
            }
            Ok(())
        }
        How::Trash => restore(&[from.to_path_buf()])
            .map_err(|e| (from.to_path_buf(), io::Error::other(e.to_string()))),
    }
}

/// Reverses a finished step (rolling back a failed action). When the model
/// could not be put back and stays at its target, returns `Err(apart)`:
/// whether its sidecar could not stay with it (back at the source).
fn undo_step(from_root: &Path, to_root: &Path, s: &Step, how: How) -> Result<(), bool> {
    let from = join_rel(from_root, &s.from_rel);
    let to = join_rel(to_root, &s.to_rel);
    let side = (s.kind == ModelKind::SingleFile && how != How::Trash)
        .then(|| {
            (
                sidecar::path_for(to_root, &s.to_rel, s.kind),
                sidecar::path_for(from_root, &s.from_rel, s.kind),
            )
        })
        .filter(|(side_to, _)| side_to.exists());
    // The part's other formats first.
    if s.kind == ModelKind::SingleFile && how != How::Trash {
        for other in companions(to_root, &s.to_rel) {
            let back = join_rel(from_root, &companion_target(&other, &s.from_rel));
            if let Err(e) = put_back(&back, &join_rel(to_root, &other), how) {
                tracing::error!(from = %other, to = %back.display(), error = %e.1, "could not roll back a part's other format");
                return Err(false);
            }
        }
    }
    // The sidecar first: if it can't go back, neither does the model.
    if let Some((side_to, side_from)) = &side
        && let Err(e) = move_path(side_to, side_from, &no_journal)
    {
        tracing::error!(from = %side_to.display(), to = %side_from.display(), error = %e.1, "could not roll back a sidecar");
        return Err(false);
    }
    if let Err(e) = put_back(&from, &to, how) {
        tracing::error!(from = %to.display(), to = %from.display(), error = %e.1, "could not roll back a file action step");
        if let Some((side_to, side_from)) = &side
            && let Err(e) = move_path(side_from, side_to, &no_journal)
        {
            tracing::error!(path = %side_from.display(), error = %e.1, "sidecar left apart from its model");
            return Err(true);
        }
        return Err(false);
    }
    Ok(())
}

/// After a crash, settles a rename or copy step from what the disk shows:
/// returns whether the model is at its target. A copy left at the target
/// next to an intact original (or a copy back cut short next to a whole
/// target) is removed, but only when it is provably a copy of the other;
/// the only complete copy is never removed. A single file's sidecar is
/// settled the same way, keeping the one next to the model. Blocking.
fn settle_step(
    fs: &dyn Fs,
    from: &Path,
    to: &Path,
    how: How,
    sides: Option<(PathBuf, PathBuf)>,
) -> bool {
    // Through `fs`, so a share that drops while settling reads as gone
    // (tests drop it with `faults`).
    let exists = |p: &Path| fs.metadata(p).is_ok();
    let at_target = match (exists(from), exists(to)) {
        (false, true) => true,
        (true, true) if how == How::Copy => drop_copy(from, to) == Some(false),
        _ => false,
    };
    if let Some((side_from, side_to)) = sides {
        let (here, there) = if at_target {
            (side_to, side_from)
        } else {
            (side_from, side_to)
        };
        match (exists(&here), exists(&there)) {
            (true, true) => {
                drop_copy(&here, &there);
            }
            // The crash came between the model and its sidecar: the
            // sidecar joins the model.
            (false, true) => {
                if let Err((path, e)) = move_path(&there, &here, &no_journal) {
                    tracing::warn!(path = %path.display(), error = %e, "after a crash a sidecar stays apart from its model");
                }
            }
            _ => {}
        }
    }
    at_target
}

/// After a crash: other formats of a single file still at `src` (beside
/// where it was) move to `dst` (beside where it is). Blocking.
fn settle_formats(
    (src_root, src_rel): (&PathBuf, &String),
    (dst_root, dst_rel): (&PathBuf, &String),
) {
    if src_root == dst_root && src_rel == dst_rel {
        return;
    }
    for other in companions(src_root, src_rel) {
        let target = companion_target(&other, dst_rel);
        if src_root == dst_root && (other == target || base(&other) == base(dst_rel)) {
            continue;
        }
        let (a, b) = (join_rel(src_root, &other), join_rel(dst_root, &target));
        if b.exists() {
            drop_copy(&b, &a);
            continue;
        }
        if let Err((path, e)) = move_path(&a, &b, &no_journal) {
            tracing::warn!(path = %path.display(), error = %e, "after a crash a part's other format stays apart from its model");
        }
    }
}

/// With both `a` and `b` present: removes `b` if it is a whole or partial
/// copy of `a` (`Some(true)`, `a` kept), else `a` if it is a partial copy of
/// `b` (`Some(false)`, `b` kept). Leaves both when neither is (`None`).
fn drop_copy(a: &Path, b: &Path) -> Option<bool> {
    use fsx::CopyState::{Complete, Partial};
    let (keep_a, drop) = match (fsx::copy_state(a, b), fsx::copy_state(b, a)) {
        (Ok(Complete | Partial), _) => (true, b),
        (_, Ok(Partial)) => (false, a),
        _ => {
            tracing::warn!(a = %a.display(), b = %b.display(), "after a crash both copies are there and neither is a copy of the other; left alone");
            return None;
        }
    };
    match remove_path(drop) {
        Ok(()) => Some(keep_a),
        Err(e) => {
            tracing::warn!(path = %drop.display(), error = %e, "could not remove an unfinished copy");
            None
        }
    }
}

/// A sidecar left behind by a model Printdex removed, for
/// [`trash_sidecars`]: the model, its name and the sidecar's path relative
/// to the library.
pub(crate) struct LeftSidecar {
    pub model: ModelId,
    pub name: String,
    pub rel_path: String,
}

/// Moves the sidecars in `items` (under library `lib` at `root`) that exist
/// to the system trash as one journaled trash action, so a crash halfway is
/// settled by `reconcile_ops` and undo can bring them back. Each step names
/// the sidecar itself with kind `folder`, so neither undo nor reconcile
/// looks for other files next to it. Called by a scan, which already holds
/// the library.
pub(crate) async fn trash_sidecars(
    db: &crate::db::Db,
    lib: LibraryId,
    root: &Path,
    items: Vec<LeftSidecar>,
) -> Result<()> {
    let steps: Vec<Step> = items
        .into_iter()
        .filter(|s| join_rel(root, &s.rel_path).is_file())
        .map(|s| Step {
            model: s.model,
            kind: ModelKind::Folder,
            new_name: s.name.clone(),
            name: s.name,
            from_lib: lib,
            from_rel: s.rel_path.clone(),
            to_lib: lib,
            to_rel: s.rel_path,
            how: How::Trash,
        })
        .collect();
    if steps.is_empty() {
        return Ok(());
    }
    let op = db.insert_op(OpKind::Trash, &steps).await?;
    let paths: Vec<PathBuf> = steps.iter().map(|s| join_rel(root, &s.from_rel)).collect();
    let trashed = tokio::task::spawn_blocking(move || -> io::Result<()> {
        // Checked one by one, then trashed together; a test's `Instead`
        // takes a path out of the batch.
        let mut real = Vec::new();
        for p in &paths {
            faults::perform(Op::Trash, p, || {
                real.push(p.clone());
                Ok(())
            })?;
        }
        if !real.is_empty() {
            // Safe because the trash keeps them and the action is journaled (undo restores them).
            trash::delete_all(&real).map_err(|e| trash_error(e, &real))?;
        }
        Ok(())
    })
    .await
    .unwrap_or_else(|e| Err(io::Error::other(e.to_string())));
    match trashed {
        Ok(()) => db.set_op_state(op, OpState::Done).await,
        Err(e) => {
            db.set_op_state(op, OpState::Failed).await?;
            Err(io_err(root, e))
        }
    }
}

fn trash_path(p: &Path) -> io::Result<()> {
    faults::perform(Op::Trash, p, || {
        // Safe because only originals whose verified copy is in place are trashed, and the trash keeps them.
        trash::delete(p).map_err(|e| io::Error::other(e.to_string()))
    })
}

/// Removes the folders in `dirs` (made in that order, parents first)
/// that are empty, deepest first. A folder something landed in stays.
fn remove_empty_dirs(dirs: &[PathBuf]) {
    for d in dirs.iter().rev() {
        if let Err(e) = std::fs::remove_dir(d)
            && d.exists()
        {
            tracing::debug!(path = %d.display(), error = %e, "kept a folder a rolled-back action made");
        }
    }
}

fn remove_path(p: &Path) -> io::Result<()> {
    faults::perform(Op::Remove, p, || {
        // Safe because callers remove only our own copies, after checking the other copy is whole.
        if std::fs::symlink_metadata(p)?.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_of(e: trash::Error) -> io::ErrorKind {
        trash_error(e, &[PathBuf::from("/lib/item")]).kind()
    }

    #[test]
    fn trash_errors_map_by_what_they_mean() {
        use io::ErrorKind as K;
        let unknown = |d: &str| trash::Error::Unknown {
            description: d.into(),
        };
        // No trash anywhere.
        for d in [
            "Could not find a valid 'home trash' nor valid trashes on other mount points",
            "The 'home trash' either does not exist or is not a directory (or a link pointing to a dir)",
            "Neither the XDG_DATA_HOME nor the HOME environment variable was found",
            "Neither '/proc/mounts' nor '/etc/mtab' could be opened.",
        ] {
            assert_eq!(kind_of(unknown(d)), K::Unsupported, "{d}");
        }
        // Anything else is not "no trash".
        assert_eq!(kind_of(unknown("something broke")), K::Other);
        assert_eq!(
            kind_of(trash::Error::Os {
                code: 32,
                description: "in use".into()
            }),
            K::Other
        );
        assert_eq!(
            kind_of(trash::Error::CouldNotAccess { target: "x".into() }),
            K::NotFound
        );
        assert_eq!(kind_of(trash::Error::TargetedRoot), K::Other);
        assert_eq!(
            kind_of(trash::Error::CanonicalizePath {
                original: PathBuf::from("x")
            }),
            K::Other
        );
    }

    /// The Windows shell's HRESULTs (as trash 5.4.0 passes them in
    /// `Error::Os`): a drive or share without a Recycle Bin is "no trash",
    /// a full drive is a full disk, anything else stays `Other`.
    #[test]
    fn windows_trash_codes_map_by_what_they_mean() {
        use io::ErrorKind as K;
        let os = |hresult: u32| trash::Error::Os {
            code: i32::from_ne_bytes(hresult.to_ne_bytes()),
            description: "shell".into(),
        };
        // COPYENGINE_E_RECYCLE_FORCE_NUKE, COPYENGINE_E_RECYCLE_BIN_NOT_FOUND
        assert_eq!(kind_of(os(0x8027_0036)), K::Unsupported);
        assert_eq!(kind_of(os(0x8027_003A)), K::Unsupported);
        // COPYENGINE_E_DISK_FULL, COPYENGINE_E_DISK_FULL_CLEAN
        assert_eq!(kind_of(os(0x8027_0032)), K::StorageFull);
        assert_eq!(kind_of(os(0x8027_0033)), K::StorageFull);
        // COPYENGINE_E_RECYCLE_SIZE_TOO_BIG is not "no trash".
        assert_eq!(kind_of(os(0x8027_0037)), K::Other);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trash_file_system_errors_keep_their_cause() {
        use io::ErrorKind as K;
        let fs_at = |p: &str, k: K| trash::Error::FileSystem {
            path: PathBuf::from(p),
            source: io::Error::from(k),
        };
        let fs = |k: K| fs_at("/home/u/.local/share/Trash", k);
        // The item itself (or something in it) vanished: not a missing trash.
        assert_eq!(kind_of(fs_at("/lib/item", K::NotFound)), K::NotFound);
        assert_eq!(kind_of(fs_at("/lib/item/a.stl", K::NotFound)), K::NotFound);
        assert_eq!(kind_of(fs(K::NotFound)), K::Unsupported);
        assert_eq!(kind_of(fs(K::PermissionDenied)), K::PermissionDenied);
        assert_eq!(kind_of(fs(K::StorageFull)), K::StorageFull);
        let full = step_error(
            Path::new("/a/b"),
            trash_error(fs(K::StorageFull), &[]),
            &trash_step(),
        );
        assert!(matches!(full, CoreError::DiskFull(_)), "{full:?}");
        let gone = step_error(
            Path::new("/a/b"),
            trash_error(fs(K::NotFound), &[]),
            &trash_step(),
        );
        assert!(
            matches!(gone, CoreError::TrashUnavailable(Some(_))),
            "{gone:?}"
        );
        let other = step_error(
            Path::new("/a/b"),
            trash_error(fs(K::Other), &[]),
            &trash_step(),
        );
        assert!(
            !matches!(other, CoreError::TrashUnavailable(_)),
            "{other:?}"
        );
    }

    #[cfg(target_os = "linux")]
    fn trash_step() -> Step {
        Step {
            model: crate::ModelId::new(),
            name: "a".into(),
            kind: ModelKind::Folder,
            from_lib: crate::LibraryId::new(),
            from_rel: "a".into(),
            to_lib: crate::LibraryId::new(),
            to_rel: "a".into(),
            new_name: "a".into(),
            how: How::Trash,
        }
    }

    #[test]
    fn names_that_work_everywhere() {
        for ok in ["Wall hook", "Dragon v2.stl", "Ätzend", "a.b.c"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "a:b",
            "what?",
            "trail.",
            "trail ",
            " lead",
            "CON",
            "com1.stl",
            "tab\there",
            "con.txt",
            "LPT1",
            "lpt9.tar.gz",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(valid_name(&"a".repeat(255)));
        assert!(!valid_name(&"a".repeat(256)));
        // The limit is in bytes, not characters.
        assert!(!valid_name(&"ä".repeat(128)));
    }

    #[test]
    fn path_helpers() {
        assert_eq!(parent_rel("a/b/c"), "a/b");
        assert_eq!(parent_rel("c"), "");
        assert_eq!(base("a/b/c.stl"), "c.stl");
        assert_eq!(child("", "x"), "x");
        assert_eq!(child("a", "x"), "a/x");
        assert!(inside("a/b", "a"));
        assert!(inside("a", "a"));
        assert!(!inside("ab", "a"));
        assert_eq!(model_name("hook.stl", ModelKind::SingleFile), "hook");
        assert_eq!(model_name("Hook v2", ModelKind::Folder), "Hook v2");
    }
}
