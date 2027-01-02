use std::{collections::BTreeMap, path::PathBuf, sync::mpsc};

use super::native_io::{default_export_dir, ensure_sekai_json_extension, list_saved_project_paths};
#[cfg(not(test))]
use super::native_io::{pick_open_project_path, pick_save_project_path, NativeDialogOutcome};
use super::{
    authoring::{AuthoringSession, SaveStamp},
    project_file::{
        compare_generator, current_generator_identity, upgrade_copy, Compatibility,
        GeneratorIdentity, ProjectFile, ProjectView,
    },
    project_io::{
        read_project, save_project, DiskStamp, LoadedProject, ProjectIoError, SaveExpectation,
        SaveReceipt,
    },
    AuthorInputs, PendingOpenBuild, TemplateApp,
};
use crate::ui::i18n::tr;

/// Native project commands; input history stays in the authoring session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProjectAction {
    New,
    OpenDialog,
    Open(PathBuf),
    Save,
    SaveAsDialog,
    SaveAs(PathBuf),
    Undo,
    Redo,
    CancelBuild,
    RetryBuild,
    Exit,
}

struct ProjectIoCompletion {
    id: u64,
    epoch: u64,
    result: Result<ProjectIoOutcome, ProjectIoError>,
}

enum ProjectIoOutcome {
    Opened(Box<LoadedProject>),
    Saved(SaveReceipt),
    Inspected(DiskStamp),
}

/// One short native worker, distinct from the single world-build slot.
struct PendingProjectIo {
    timing: Option<IoTiming>,
    id: u64,
    epoch: u64,
    revision: u64,
    save_stamp: Option<SaveStamp>,
    path: PathBuf,
    receiver: mpsc::Receiver<ProjectIoCompletion>,
    worker: Option<std::thread::JoinHandle<()>>,
}

enum IoTask {
    Read,
    Save(Box<ProjectFile>, SaveExpectation),
    InspectOverwrite,
}

#[derive(Clone, Copy)]
enum PathDialog {
    Open,
    SaveAs,
}

struct PendingConfirmation {
    epoch: u64,
    revision: u64,
    input_edit: Option<AuthorInputs>,
    kind: ConfirmationKind,
}

enum ConfirmationKind {
    Unsaved(ProjectAction),
    Compatibility {
        path: PathBuf,
        loaded: Box<LoadedProject>,
        current: GeneratorIdentity,
        compatibility: Compatibility,
        timing: Option<super::build_metrics::OpenTiming>,
    },
    Overwrite {
        path: PathBuf,
        disk_stamp: DiskStamp,
    },
}

#[derive(Clone, Copy)]
enum ConfirmationChoice {
    Save,
    Discard,
    Continue,
    Cancel,
}

/// Presentation and file identity only; editable recipes live in AuthoringSession.
#[derive(Default)]
pub(super) struct ProjectUiState {
    path: Option<PathBuf>,
    disk_stamp: Option<DiskStamp>,
    path_text: String,
    path_dialog: Option<PathDialog>,
    saved_recipes: Vec<PathBuf>,
    confirmation: Option<PendingConfirmation>,
    after_save: Option<(u64, ProjectAction)>,
    io: Option<PendingProjectIo>,
    next_io_id: u64,
    status: Option<String>,
    conflict_path: Option<PathBuf>,
    extensions: BTreeMap<String, serde_json::Value>,
    upgraded_from: Option<GeneratorIdentity>,
    protected_source: Option<PathBuf>,
    exit_approved: bool,
}

impl ProjectUiState {
    fn entered_path(&self) -> Option<PathBuf> {
        let path = PathBuf::from(&self.path_text);
        (!self.path_text.trim().is_empty() && path.is_absolute()).then_some(path)
    }
}

impl TemplateApp {
    /// Includes pending numeric text without duplicating recipe dirty state.
    pub(super) fn project_is_dirty(&self) -> bool {
        self.authoring.is_dirty() || self.input_edit.is_some()
    }

    /// Applies a UI command before any completion may settle.
    pub(super) fn dispatch_project_action(&mut self, action: ProjectAction, ctx: &egui::Context) {
        match action {
            ProjectAction::Undo | ProjectAction::Redo => {
                release_project_text_focus(ctx);
                self.navigate_history(match action {
                    ProjectAction::Undo => AuthoringSession::undo,
                    _ => AuthoringSession::redo,
                });
                self.project_ui.status = None;
            }
            ProjectAction::CancelBuild => self.cancel_world_build(),
            ProjectAction::RetryBuild => {
                if self.input_edit.is_some() {
                    self.project_ui.status = Some(
                        tr(
                            "请先提交或取消参数文本，再重建",
                            "Commit or cancel pending text edits before rebuilding",
                        )
                        .into(),
                    );
                } else {
                    self.pending_open_build = None;
                    self.request_spherical_world_build();
                }
            }
            ProjectAction::OpenDialog => {
                let mut next = Vec::new();
                self.request_open_dialog(&mut next);
                for next_action in next {
                    self.dispatch_project_action(next_action, ctx);
                }
            }
            ProjectAction::Save => {
                if self.input_edit.is_some() {
                    self.project_ui.status = Some(
                        tr(
                            "请先提交或取消参数文本，再保存",
                            "Commit or cancel pending text edits before saving",
                        )
                        .into(),
                    );
                    self.project_ui.after_save = None;
                    return;
                }
                if let Some(path) = self.project_ui.path.clone() {
                    self.start_project_save(path, None, ctx);
                } else {
                    self.request_save_as_dialog(ctx);
                }
            }
            ProjectAction::SaveAsDialog => self.request_save_as_dialog(ctx),
            ProjectAction::SaveAs(path) => self.start_project_save(path, None, ctx),
            action @ (ProjectAction::New | ProjectAction::Open(_) | ProjectAction::Exit) => {
                if self.project_is_dirty() {
                    if matches!(action, ProjectAction::Exit) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                    self.set_project_confirmation(ConfirmationKind::Unsaved(action));
                } else {
                    self.continue_project_action(action, ctx);
                }
            }
        }
    }

    fn continue_project_action(&mut self, action: ProjectAction, ctx: &egui::Context) {
        match action {
            ProjectAction::New => {
                release_project_text_focus(ctx);
                self.cancel_world_build();
                if let Err(error) = self.authoring.reset_project(AuthorInputs::default(), false) {
                    self.project_ui.status = Some(error.to_string());
                    return;
                }
                self.terrain_sculpt.cancel_active_stroke();
                self.terrain_sculpt.clear_imported_mask_session();
                self.cartography_ui.reset_session();
                self.terrain_sculpt_preview.clear();
                self.clear_project_publication();
                self.project_ui.path = None;
                self.project_ui.disk_stamp = None;
                self.project_ui.extensions.clear();
                self.project_ui.upgraded_from = None;
                self.project_ui.protected_source = None;
                self.project_ui.status = Some(
                    tr(
                        "新项目尚未保存；点击重建生成地图",
                        "New recipe unsaved; click Rebuild to generate the world",
                    )
                    .into(),
                );
                self.project_ui.after_save = None;
            }
            ProjectAction::Open(path) => {
                release_project_text_focus(ctx);
                self.start_project_io(path, None, IoTask::Read, ctx);
            }
            ProjectAction::Exit => {
                self.cancel_world_build();
                self.project_ui.exit_approved = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    fn clear_project_publication(&mut self) {
        self.input_edit = None;
        self.author_input_error = None;
        self.pending_rebuild = None;
        self.spherical_presentation
            .with_resource(|published| *published = None);
        self.published_world_token = None;
        // Project revisions restart at zero, even for another catalog on the same terrain.
        self.published_minerals = None;
        self.preview_minerals = None;
        self.resource_trade = None;
        self.wonders = Default::default();
        self.amplified_detail = None;
        self.amplified_mesh = None;
        self.river_polylines = None;
        self.river_radius_m = None;
        self.formation_geometry = None;
        self.amplified_pick_batches = None;
        self.amplified_context = None;
        self.site_climatology.synchronize_world(None);
        self.stage_cache = crate::engine::MemoryStageCache::new();
        self.active_runtime_graph = None;
        self.active_runtime_stage_ids.clear();
        self.spherical_inspector_cache = super::SphericalInspectorCache::default();
        self.spherical_runtime_error = None;
    }

    fn start_project_save(
        &mut self,
        path: PathBuf,
        expected: Option<SaveExpectation>,
        ctx: &egui::Context,
    ) {
        if self.input_edit.is_some() {
            self.project_ui.status = Some(
                tr(
                    "请先提交或取消参数文本，再保存",
                    "Commit or cancel pending text edits before saving",
                )
                .into(),
            );
            self.project_ui.after_save = None;
            return;
        }
        let mut file = match ProjectFile::new(self.authoring.draft().clone()) {
            Ok(file) => file,
            Err(error) => {
                self.project_ui.status = Some(format!(
                    "{}{}{error}",
                    tr("保存失败", "Save failed"),
                    tr("：", ": "),
                ));
                self.project_ui.after_save = None;
                return;
            }
        };
        file.view =
            ProjectView::from_state(&self.spherical_canvas_state, self.reduce_loading_motion);
        file.extensions = self.project_ui.extensions.clone();
        file.upgraded_from = self.project_ui.upgraded_from.clone();
        let expected = expected.unwrap_or_else(|| {
            if self.project_ui.path.as_ref() == Some(&path) {
                self.project_ui
                    .disk_stamp
                    .map(SaveExpectation::Unchanged)
                    .unwrap_or(SaveExpectation::NewFile)
            } else {
                SaveExpectation::NewFile
            }
        });
        self.start_project_io(
            path,
            Some(self.authoring.capture_save()),
            IoTask::Save(Box::new(file), expected),
            ctx,
        );
    }

    fn start_project_io(
        &mut self,
        path: PathBuf,
        save_stamp: Option<SaveStamp>,
        task: IoTask,
        ctx: &egui::Context,
    ) {
        if self.project_ui.io.is_some() {
            self.project_ui.status = Some(
                tr(
                    "文件操作尚未结束，请稍候重试",
                    "A file operation is already running; please try again shortly",
                )
                .into(),
            );
            self.project_ui.after_save = None;
            return;
        }
        if !path.is_absolute() {
            self.project_ui.status = Some(
                tr(
                    "请输入完整的绝对文件路径",
                    "Please choose or enter an absolute file path",
                )
                .into(),
            );
            self.project_ui.after_save = None;
            return;
        }
        self.project_ui.next_io_id = self
            .project_ui
            .next_io_id
            .checked_add(1)
            .expect("project I/O ID exhausted");
        let id = self.project_ui.next_io_id;
        let epoch = self.authoring.capture_save().epoch;
        let worker_path = path.clone();
        let protected = self.project_ui.protected_source.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        self.project_ui.status = Some(
            match task {
                IoTask::Read => tr("正在读取项目…", "Opening recipe…"),
                IoTask::Save(..) => tr("正在保存配方…", "Saving recipe…"),
                IoTask::InspectOverwrite => tr("正在检查磁盘版本…", "Inspecting file on disk…"),
            }
            .into(),
        );
        let timing = self
            .frame_sampler
            .is_requested_or_enabled()
            .then(|| IoTiming {
                started_at: std::time::Instant::now(),
                operation: match task {
                    IoTask::Read => "read_and_decode",
                    IoTask::Save(..) => "encode_validate_and_save",
                    IoTask::InspectOverwrite => "read_decode_and_inspect",
                },
                duration: std::sync::Arc::new(std::sync::OnceLock::new()),
            });
        let worker_timing = timing.clone();
        let worker = std::thread::spawn(move || {
            let started = worker_timing.as_ref().map(|_| std::time::Instant::now());
            let result = match task {
                IoTask::Read => read_project(&worker_path)
                    .map(Box::new)
                    .map(ProjectIoOutcome::Opened),
                IoTask::InspectOverwrite => read_project(&worker_path)
                    .map(|loaded| ProjectIoOutcome::Inspected(loaded.disk_stamp)),
                IoTask::Save(file, expected) => {
                    if protected
                        .as_ref()
                        .is_some_and(|source| same_existing_path(source, &worker_path))
                    {
                        Err(ProjectIoError::Write {
                            source: std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                tr(
                                    "升级副本必须保存到其他路径，原项目保留",
                                    "Upgraded copies must be saved to a new path; original file is preserved",
                                ),
                            ),
                            recovery_paths: vec![],
                        })
                    } else {
                        save_project(&worker_path, &file, expected).map(ProjectIoOutcome::Saved)
                    }
                }
            };
            if let (Some(timing), Some(started)) = (&worker_timing, started) {
                let _ = timing.duration.set(started.elapsed());
            }
            let _ = sender.send(ProjectIoCompletion { id, epoch, result });
            worker_ctx.request_repaint();
        });
        self.project_ui.io = Some(PendingProjectIo {
            timing,
            id,
            epoch,
            revision: self.authoring.revision(),
            save_stamp,
            path,
            receiver,
            worker: Some(worker),
        });
        ctx.request_repaint();
    }

    /// Receives only completed native workers and rejects stale operation identities.
    pub(super) fn poll_project_io(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.project_ui.io.as_mut() else {
            return;
        };
        if pending
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let Some(worker) = pending.worker.take() {
            if worker.join().is_err() {
                if let Some(timing) = &pending.timing {
                    timing.emit("failed");
                }
                self.project_ui.status = Some(
                    tr(
                        "文件操作失败：线程意外终止",
                        "File operation failed: worker thread exited unexpectedly",
                    )
                    .into(),
                );
                self.project_ui.io = None;
                self.project_ui.after_save = None;
                ctx.request_repaint();
                return;
            }
        }
        let completion = match pending.receiver.try_recv() {
            Ok(completion) => completion,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(timing) = &pending.timing {
                    timing.emit("failed");
                }
                self.project_ui.io = None;
                self.project_ui.after_save = None;
                self.project_ui.status = Some(
                    tr(
                        "文件操作失败：线程没有返回结果",
                        "File operation failed: worker thread returned no result",
                    )
                    .into(),
                );
                ctx.request_repaint();
                return;
            }
        };
        let pending = self
            .project_ui
            .io
            .take()
            .expect("received project I/O was pending");
        if completion.id != pending.id
            || completion.epoch != pending.epoch
            || completion.epoch != self.authoring.capture_save().epoch
        {
            if let Some(timing) = &pending.timing {
                timing.emit("stale");
            }
            return;
        }
        if let Some(timing) = &pending.timing {
            if let Err(error) = &completion.result {
                super::emit_runtime_line(&format!(
                    "SEKAI_PROJECT_IO_ERROR operation={} error={error}",
                    timing.operation
                ));
            }
            timing.emit(if completion.result.is_ok() {
                "completed"
            } else {
                "failed"
            });
        }
        self.project_ui.conflict_path = None;
        match completion.result {
            Ok(ProjectIoOutcome::Opened(loaded)) => {
                if pending.revision != self.authoring.revision() || self.input_edit.is_some() {
                    // A discard authorized before the read cannot discard edits made
                    // while it ran. Re-read only after another explicit choice.
                    self.dispatch_project_action(ProjectAction::Open(pending.path), ctx);
                } else {
                    let timing = pending.timing.as_ref().and_then(|timing| {
                        timing
                            .duration
                            .get()
                            .map(|duration| super::build_metrics::OpenTiming {
                                started_at: timing.started_at,
                                read_and_decode: *duration,
                            })
                    });
                    self.receive_open_project_observed(pending.path, *loaded, timing);
                }
            }
            Ok(ProjectIoOutcome::Inspected(disk_stamp)) => {
                self.project_ui.status = Some(
                    tr(
                        "磁盘版本已检查，请确认覆盖",
                        "File on disk inspected; please confirm overwrite",
                    )
                    .into(),
                );
                self.set_project_confirmation(ConfirmationKind::Overwrite {
                    path: pending.path,
                    disk_stamp,
                });
            }
            Ok(ProjectIoOutcome::Saved(receipt)) => {
                let Some(stamp) = pending.save_stamp else {
                    return;
                };
                if !self.authoring.mark_saved(stamp) {
                    return;
                }
                self.project_ui.path = Some(receipt.path);
                self.project_ui.disk_stamp = Some(receipt.disk_stamp);
                self.project_ui.status = Some(match receipt.backup {
                    Some(path) => {
                        if crate::ui::i18n::is_english() {
                            format!(
                                "Recipe saved; previous backup: {}. World rebuilds on reopen",
                                path.display()
                            )
                        } else {
                            format!("配方已保存；旧配方备份：{}。重开需重新生成", path.display())
                        }
                    }
                    None => tr(
                        "配方已保存；重开需重新生成",
                        "Recipe saved; world rebuilds on reopen",
                    )
                    .into(),
                });
                if let Some((epoch, action)) = self.project_ui.after_save.take() {
                    if epoch == self.authoring.capture_save().epoch {
                        self.dispatch_project_action(action, ctx);
                    }
                }
            }
            Err(error) => {
                let operation = if pending.save_stamp.is_some() {
                    tr("保存失败", "Save failed")
                } else {
                    tr("打开或检查失败", "Open or inspect failed")
                };
                let paths = error
                    .recovery_paths()
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>();
                self.project_ui.status = Some(format!(
                    "{operation}{}{error}{}",
                    tr("：", ": "),
                    if paths.is_empty() {
                        String::new()
                    } else if crate::ui::i18n::is_english() {
                        format!(
                            "; readable locations on return (full recovery unverified): {}",
                            paths.join(", ")
                        )
                    } else {
                        format!(
                            "；返回时可读的文件位置（未确认完整恢复）：{}",
                            paths.join("，")
                        )
                    }
                ));
                if pending.save_stamp.is_some() && matches!(error, ProjectIoError::Conflict { .. })
                {
                    self.project_ui.conflict_path = Some(pending.path);
                }
                self.project_ui.after_save = None;
            }
        }
        ctx.request_repaint();
    }

    #[cfg(test)]
    fn receive_open_project(&mut self, path: PathBuf, loaded: LoadedProject) {
        self.receive_open_project_observed(path, loaded, None);
    }

    fn receive_open_project_observed(
        &mut self,
        path: PathBuf,
        loaded: LoadedProject,
        timing: Option<super::build_metrics::OpenTiming>,
    ) {
        let current = match current_generator_identity(&loaded.file.inputs) {
            Ok(current) => current,
            Err(error) => {
                self.project_ui.status = Some(format!(
                    "{}{}{error}",
                    tr("打开失败", "Open failed"),
                    tr("：", ": "),
                ));
                return;
            }
        };
        let mut compatibility = compare_generator(&loaded.file.generator, &current);
        if loaded.file.format_version < super::project_file::PROJECT_FORMAT_VERSION {
            let mut reasons = match compatibility {
                Compatibility::UpgradeRequired(reasons) => reasons,
                Compatibility::Exact | Compatibility::PlatformConfirmationRequired => Vec::new(),
            };
            reasons.push("recipe format".into());
            compatibility = Compatibility::UpgradeRequired(reasons);
        }
        if compatibility == Compatibility::Exact {
            self.install_open_project(path, loaded, false, false, timing);
        } else {
            self.set_project_confirmation(ConfirmationKind::Compatibility {
                path,
                loaded: Box::new(loaded),
                current,
                compatibility,
                timing,
            });
        }
    }

    fn install_open_project(
        &mut self,
        path: PathBuf,
        loaded: LoadedProject,
        upgraded: bool,
        platform: bool,
        timing: Option<super::build_metrics::OpenTiming>,
    ) {
        let (canvas, reduce_motion) = match loaded.file.view.clone().try_into_state() {
            Ok(view) => view,
            Err(error) => {
                self.project_ui.status = Some(format!(
                    "{}{}{error}",
                    tr("打开失败", "Open failed"),
                    tr("：", ": "),
                ));
                return;
            }
        };
        // Cancel the OLD epoch before reset. Cancel after setting the intent would erase
        // the new project's one-shot request while its old worker is still exiting.
        self.cancel_world_build();
        if let Err(error) = self.authoring.reset_project(loaded.file.inputs, !upgraded) {
            self.project_ui.status = Some(format!(
                "{}{}{error}",
                tr("打开失败", "Open failed"),
                tr("：", ": "),
            ));
            return;
        }
        self.terrain_sculpt.cancel_active_stroke();
        self.terrain_sculpt.clear_imported_mask_session();
        self.cartography_ui.reset_session();
        self.terrain_sculpt_preview.clear();
        self.clear_project_publication();
        self.spherical_canvas_state = canvas;
        self.reduce_loading_motion = reduce_motion;
        self.project_ui.path = (!upgraded).then(|| path.clone());
        self.project_ui.disk_stamp = (!upgraded).then_some(loaded.disk_stamp);
        self.project_ui.protected_source = upgraded.then_some(path);
        self.project_ui.extensions = loaded.file.extensions;
        self.project_ui.upgraded_from = loaded.file.upgraded_from;
        self.project_ui.after_save = None;
        self.project_ui.status = Some(
            if upgraded {
                tr(
                    "已用当前生成器升级为副本；原文件保留，请另存为",
                    "Upgraded to a new copy using the current generator; original preserved—use Save As",
                )
            } else if platform {
                tr(
                    "项目已打开，配方已恢复；已确认跨平台重建，不保证逐位恢复",
                    "Project opened; cross-platform rebuild confirmed (bit-exactness not guaranteed)",
                )
            } else {
                tr(
                    "项目已打开，保存的配方已恢复",
                    "Project opened; saved recipe restored",
                )
            }
            .into(),
        );
        let stamp = self.authoring.capture_build_stamp();
        self.pending_open_build = Some(PendingOpenBuild {
            timing,
            epoch: stamp.epoch,
            recipe_id: stamp.terrain_recipe_id,
        });
    }

    fn resolve_project_confirmation(&mut self, choice: ConfirmationChoice, ctx: &egui::Context) {
        let Some(pending) = self.project_ui.confirmation.take() else {
            return;
        };
        if pending.epoch != self.authoring.capture_save().epoch {
            return;
        }
        if !matches!(choice, ConfirmationChoice::Cancel)
            && (pending.revision != self.authoring.revision()
                || pending.input_edit != self.input_edit)
        {
            match pending.kind {
                ConfirmationKind::Compatibility { path, .. } => {
                    self.dispatch_project_action(ProjectAction::Open(path), ctx);
                }
                kind => self.set_project_confirmation(kind),
            }
            self.project_ui.status = Some(
                tr(
                    "确认期间参数已变化，请重新确认项目操作",
                    "Parameters changed while confirming; please confirm the project action again",
                )
                .into(),
            );
            return;
        }
        match (pending.kind, choice) {
            (ConfirmationKind::Unsaved(action), ConfirmationChoice::Save) => {
                self.project_ui.after_save = Some((pending.epoch, action));
                self.dispatch_project_action(ProjectAction::Save, ctx);
            }
            (ConfirmationKind::Unsaved(action), ConfirmationChoice::Discard) => {
                self.input_edit = None;
                self.author_input_error = None;
                self.continue_project_action(action, ctx);
            }
            (
                ConfirmationKind::Compatibility {
                    path,
                    mut loaded,
                    current,
                    compatibility,
                    timing,
                },
                ConfirmationChoice::Continue,
            ) => {
                let upgraded = matches!(compatibility, Compatibility::UpgradeRequired(_));
                if upgraded {
                    loaded.file = upgrade_copy(&loaded.file, current);
                }
                self.install_open_project(path, *loaded, upgraded, !upgraded, timing);
            }
            (ConfirmationKind::Overwrite { path, disk_stamp }, ConfirmationChoice::Continue) => {
                self.start_project_save(
                    path,
                    Some(SaveExpectation::ConfirmedOverwrite(disk_stamp)),
                    ctx,
                );
            }
            _ => {
                self.project_ui.after_save = None;
                self.project_ui.status =
                    Some(tr("项目操作已取消", "Project action cancelled").into());
            }
        }
    }

    fn set_project_confirmation(&mut self, kind: ConfirmationKind) {
        self.project_ui.confirmation = Some(PendingConfirmation {
            epoch: self.authoring.capture_save().epoch,
            revision: self.authoring.revision(),
            input_edit: self.input_edit.clone(),
            kind,
        });
    }

    fn default_recipe_name(&self) -> String {
        format!("sekai-seed{}.sekai.json", self.authoring.draft().world_seed)
    }

    fn show_project_path_dialog(&mut self, kind: PathDialog) {
        let projects_dir = default_export_dir("projects");
        let _ = std::fs::create_dir_all(&projects_dir);
        self.project_ui.saved_recipes = list_saved_project_paths(&projects_dir);
        self.project_ui.path_text = match (self.project_ui.path.as_ref(), kind) {
            (Some(path), _) => path.display().to_string(),
            (None, PathDialog::SaveAs) => projects_dir
                .join(self.default_recipe_name())
                .display()
                .to_string(),
            (None, PathDialog::Open) => self
                .project_ui
                .saved_recipes
                .first()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
        };
        self.project_ui.path_dialog = Some(kind);
    }

    fn request_open_dialog(&mut self, actions: &mut Vec<ProjectAction>) {
        #[cfg(not(test))]
        {
            let initial_dir = self
                .project_ui
                .path
                .as_deref()
                .and_then(|path| path.parent());
            match pick_open_project_path(initial_dir) {
                NativeDialogOutcome::Picked(path) => {
                    actions.push(ProjectAction::Open(path));
                }
                NativeDialogOutcome::Cancelled => {}
                NativeDialogOutcome::Unavailable => {
                    self.show_project_path_dialog(PathDialog::Open);
                }
            }
        }
        #[cfg(test)]
        {
            let _ = actions;
            self.show_project_path_dialog(PathDialog::Open);
        }
    }

    fn request_save_as_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(not(test))]
        {
            let initial_dir = self
                .project_ui
                .path
                .as_deref()
                .and_then(|path| path.parent());
            let default_name = self
                .project_ui
                .path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| self.default_recipe_name());
            match pick_save_project_path(initial_dir, &default_name) {
                NativeDialogOutcome::Picked(path) => {
                    self.start_project_save(path, None, ctx);
                }
                NativeDialogOutcome::Cancelled => {
                    self.project_ui.after_save = None;
                }
                NativeDialogOutcome::Unavailable => {
                    self.show_project_path_dialog(PathDialog::SaveAs);
                }
            }
        }
        #[cfg(test)]
        {
            let _ = ctx;
            self.show_project_path_dialog(PathDialog::SaveAs);
        }
    }

    /// Collects menu actions for dispatch after this frame commits authoring input.
    pub(super) fn show_project_menus(
        &mut self,
        ui: &mut egui::Ui,
        actions: &mut Vec<ProjectAction>,
    ) {
        let show_hotkeys = !cfg!(target_os = "android");
        ui.menu_button(tr("文件", "File"), |ui| {
            let new_label = if show_hotkeys {
                tr("新建  Ctrl+N", "New  Ctrl+N")
            } else {
                tr("新建", "New")
            };
            if ui.button(new_label).clicked() {
                actions.push(ProjectAction::New);
                ui.close_menu();
            }
            let open_label = if show_hotkeys {
                tr("打开…  Ctrl+O", "Open…  Ctrl+O")
            } else {
                tr("打开…", "Open…")
            };
            if ui.button(open_label).clicked() {
                ui.close_menu();
                self.request_open_dialog(actions);
            }
            let save_label = if show_hotkeys {
                tr("保存  Ctrl+S", "Save  Ctrl+S")
            } else {
                tr("保存", "Save")
            };
            if ui.button(save_label).clicked() {
                actions.push(ProjectAction::Save);
                ui.close_menu();
            }
            let save_as_label = if show_hotkeys {
                tr("另存为…  Ctrl+Shift+S", "Save As…  Ctrl+Shift+S")
            } else {
                tr("另存为…", "Save As…")
            };
            if ui.button(save_as_label).clicked() {
                ui.close_menu();
                self.request_save_as_dialog(ui.ctx());
            }
            ui.separator();
            if ui.button(tr("退出", "Quit")).clicked() {
                actions.push(ProjectAction::Exit);
                ui.close_menu();
            }
        });
        ui.menu_button(tr("编辑", "Edit"), |ui| {
            let undo_label = if show_hotkeys {
                tr("撤销  Ctrl+Z", "Undo  Ctrl+Z")
            } else {
                tr("撤销", "Undo")
            };
            if ui.button(undo_label).clicked() {
                actions.push(ProjectAction::Undo);
                ui.close_menu();
            }
            let redo_label = if show_hotkeys {
                tr("重做  Ctrl+Shift+Z / Ctrl+Y", "Redo  Ctrl+Shift+Z / Ctrl+Y")
            } else {
                tr("重做", "Redo")
            };
            if ui.button(redo_label).clicked() {
                actions.push(ProjectAction::Redo);
                ui.close_menu();
            }
            ui.separator();
            ui.checkbox(
                &mut self.reduce_loading_motion,
                tr("减少加载位移动效", "Reduce loading motion"),
            );
        });
    }

    /// Returns file and history shortcuts only when a text widget does not own keyboard input.
    pub(super) fn project_shortcut(&self, ctx: &egui::Context) -> Option<ProjectAction> {
        if ctx.wants_keyboard_input() {
            return None;
        }
        ctx.input(|input| {
            super::command_keys(input).find_map(|command| match command {
                (egui::Key::N, false) => Some(ProjectAction::New),
                (egui::Key::O, false) => Some(ProjectAction::OpenDialog),
                (egui::Key::S, false) => Some(ProjectAction::Save),
                (egui::Key::S, true) => Some(ProjectAction::SaveAsDialog),
                (egui::Key::Z, false) => Some(ProjectAction::Undo),
                (egui::Key::Z, true) | (egui::Key::Y, _) => Some(ProjectAction::Redo),
                _ => None,
            })
        })
    }

    /// Draws absolute-path and epoch-bound confirmation dialogs.
    pub(super) fn show_project_dialogs(
        &mut self,
        ctx: &egui::Context,
        actions: &mut Vec<ProjectAction>,
    ) {
        if self
            .project_ui
            .confirmation
            .as_ref()
            .is_some_and(|pending| pending.epoch != self.authoring.capture_save().epoch)
        {
            self.project_ui.confirmation = None;
        }
        if self.project_ui.path_dialog.is_some() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.project_ui.path_dialog = None;
                self.project_ui.after_save = None;
            }
        } else if self.project_ui.confirmation.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.resolve_project_confirmation(ConfirmationChoice::Cancel, ctx);
        }
        if let Some(kind) = self.project_ui.path_dialog {
            let title = match kind {
                PathDialog::Open => tr("打开项目", "Open Recipe"),
                PathDialog::SaveAs => tr("配方另存为", "Save Recipe As"),
            };
            let mut open = true;
            let mut accepted = None;
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .constrain_to(ctx.screen_rect().shrink(8.0))
                .open(&mut open)
                .show(ctx, |ui| {
                    let p = crate::ui::theme::palette(ui);
                    let projects_dir = default_export_dir("projects");
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}{}{}",
                                tr("默认配方目录", "Recipes folder"),
                                tr("：", ": "),
                                projects_dir.display()
                            ))
                            .size(11.5)
                            .color(crate::ui::theme::rgb(p.ink_muted)),
                        );
                        if ui.small_button(tr("刷新", "Refresh")).clicked() {
                            self.project_ui.saved_recipes = list_saved_project_paths(&projects_dir);
                        }
                    });
                    if !self.project_ui.saved_recipes.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(tr(
                                "已保存配方（点击选择，双击直接打开）",
                                "Saved recipes (tap to select, double-tap to open)",
                            ))
                            .size(11.5)
                            .color(crate::ui::theme::rgb(p.ink_secondary)),
                        );
                        egui::Frame::NONE
                            .fill(crate::ui::theme::rgb(p.card_tint_bg))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                crate::ui::theme::rgb(p.border_subtle),
                            ))
                            .corner_radius(egui::CornerRadius::same(5))
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                ui.set_width(418.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("sekai_project_saved_recipes_scroll")
                                    .max_height(148.0)
                                    .show(ui, |ui| {
                                        for recipe in &self.project_ui.saved_recipes {
                                            let selected =
                                                std::path::Path::new(&self.project_ui.path_text)
                                                    == recipe;
                                            let label = recipe
                                                .file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy();
                                            let resp = ui.selectable_label(selected, label);
                                            if resp.clicked() {
                                                self.project_ui.path_text =
                                                    recipe.display().to_string();
                                            }
                                            if matches!(kind, PathDialog::Open)
                                                && resp.double_clicked()
                                            {
                                                accepted = Some(recipe.clone());
                                            }
                                        }
                                    });
                            });
                    } else if matches!(kind, PathDialog::Open) {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(tr(
                                "默认目录内暂无已保存的 .sekai.json 配方文件",
                                "No saved .sekai.json recipes found in the default folder yet",
                            ))
                            .size(11.5)
                            .color(crate::ui::theme::rgb(p.ink_muted)),
                        );
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(tr(
                            "完整的绝对文件路径（支持中文与空格）",
                            "Full absolute file path",
                        ))
                        .color(crate::ui::theme::rgb(p.ink_secondary)),
                    );
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.project_ui.path_text)
                            .desired_width(430.0),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "{}{}{}",
                            tr("目标", "Target"),
                            tr("：", ": "),
                            self.project_ui.path_text
                        ))
                        .size(11.5)
                        .color(crate::ui::theme::rgb(p.ink_muted)),
                    );
                    ui.add_space(6.0);
                    let path = self.project_ui.entered_path().map(|p| match kind {
                        PathDialog::Open => p,
                        PathDialog::SaveAs => ensure_sekai_json_extension(p),
                    });
                    ui.horizontal(|ui| {
                        if crate::ui::theme::primary_button(
                            ui,
                            path.is_some(),
                            match kind {
                                PathDialog::Open => tr("打开", "Open"),
                                PathDialog::SaveAs => tr("保存", "Save"),
                            },
                        )
                        .clicked()
                        {
                            accepted = path;
                        }
                        if crate::ui::theme::secondary_button(ui, true, tr("取消", "Cancel"))
                            .clicked()
                        {
                            self.project_ui.path_dialog = None;
                            self.project_ui.after_save = None;
                        }
                    });
                });
            if !open {
                self.project_ui.path_dialog = None;
                self.project_ui.after_save = None;
            }
            if let Some(path) = accepted {
                self.project_ui.path_dialog = None;
                actions.push(match kind {
                    PathDialog::Open => ProjectAction::Open(path),
                    PathDialog::SaveAs => ProjectAction::SaveAs(path),
                });
            }
        }
        if let Some(pending) = &self.project_ui.confirmation {
            let mut choice = None;
            let mut open = true;
            egui::Window::new(tr("确认项目操作", "Confirm Project Action"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .constrain_to(ctx.screen_rect().shrink(8.0))
                .open(&mut open)
                .show(ctx, |ui| {
                    match &pending.kind {
                        ConfirmationKind::Unsaved(_) => {
                            ui.label(tr(
                                "当前配方或参数文本尚未保存。",
                                "Current recipe or pending edits are unsaved.",
                            ));
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if crate::ui::theme::primary_button(
                                    ui,
                                    true,
                                    tr("保存", "Save"),
                                )
                                .clicked()
                                {
                                    choice = Some(ConfirmationChoice::Save);
                                }
                                if crate::ui::theme::secondary_button(
                                    ui,
                                    true,
                                    tr("放弃", "Discard"),
                                )
                                .clicked()
                                {
                                    choice = Some(ConfirmationChoice::Discard);
                                }
                                if crate::ui::theme::secondary_button(
                                    ui,
                                    true,
                                    tr("取消", "Cancel"),
                                )
                                .clicked()
                                {
                                    choice = Some(ConfirmationChoice::Cancel);
                                }
                            });
                        }
                        ConfirmationKind::Compatibility {
                            path,
                            compatibility,
                            ..
                        } => {
                            ui.label(format!("{}：{}", tr("项目", "Project"), path.display()));
                            match compatibility {
                                Compatibility::UpgradeRequired(differences) => {
                                    ui.label(tr(
                                        "原生成器或依赖不兼容，无法按原版重建。原文件将保留。",
                                        "Generator or dependency versions differ; original file will be preserved.",
                                    ));
                                    for difference in differences {
                                        ui.label(format!(
                                            "{}：{}",
                                            tr("差异", "Difference"),
                                            compatibility_label(difference)
                                        ));
                                    }
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        if crate::ui::theme::primary_button(
                                            ui,
                                            true,
                                            tr(
                                                "用当前生成器升级为副本",
                                                "Upgrade as a New Copy",
                                            ),
                                        )
                                        .clicked()
                                        {
                                            choice = Some(ConfirmationChoice::Continue);
                                        }
                                        if crate::ui::theme::secondary_button(
                                            ui,
                                            true,
                                            tr("取消", "Cancel"),
                                        )
                                        .clicked()
                                        {
                                            choice = Some(ConfirmationChoice::Cancel);
                                        }
                                    });
                                }
                                _ => {
                                    ui.label(tr(
                                        "此项目的浮点平台与当前平台不同，重新生成不保证逐位恢复。",
                                        "Floating-point platform differs; rebuild may not be bit-identical.",
                                    ));
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        if crate::ui::theme::primary_button(
                                            ui,
                                            true,
                                            tr(
                                                "确认跨平台重新生成",
                                                "Rebuild on This Platform",
                                            ),
                                        )
                                        .clicked()
                                        {
                                            choice = Some(ConfirmationChoice::Continue);
                                        }
                                        if crate::ui::theme::secondary_button(
                                            ui,
                                            true,
                                            tr("取消", "Cancel"),
                                        )
                                        .clicked()
                                        {
                                            choice = Some(ConfirmationChoice::Cancel);
                                        }
                                    });
                                }
                            }
                        }
                        ConfirmationKind::Overwrite { path, .. } => {
                            ui.label(format!(
                                "{}：{}",
                                tr("确认覆盖当前磁盘配方", "Confirm overwriting recipe on disk"),
                                path.display()
                            ));
                            ui.label(tr(
                                "保存时会再次检查磁盘版本并保留旧配方备份。",
                                "The disk version will be re-checked and a backup of the previous file kept.",
                            ));
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if crate::ui::theme::primary_button(
                                    ui,
                                    true,
                                    tr("确认覆盖", "Overwrite"),
                                )
                                .clicked()
                                {
                                    choice = Some(ConfirmationChoice::Continue);
                                }
                                if crate::ui::theme::secondary_button(
                                    ui,
                                    true,
                                    tr("取消", "Cancel"),
                                )
                                .clicked()
                                {
                                    choice = Some(ConfirmationChoice::Cancel);
                                }
                            });
                        }
                    }
                });
            if !open {
                choice = Some(ConfirmationChoice::Cancel);
            }
            if let Some(choice) = choice {
                self.resolve_project_confirmation(choice, ctx);
            }
        }
    }

    /// Routes system window-close requests through the unsaved-recipe decision.
    pub(super) fn intercept_project_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) && !self.project_ui.exit_approved {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dispatch_project_action(ProjectAction::Exit, ctx);
        }
    }

    /// Displays recipe save identity and the published map source independently.
    pub(super) fn show_project_status(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = crate::ui::theme::palette(ui);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(
            egui::RichText::new(
                self.project_ui
                    .path
                    .as_ref()
                    .map(|path| format!("{}：{}", tr("项目", "Recipe"), path.display()))
                    .unwrap_or_else(|| tr("未命名项目", "Untitled Recipe").into()),
            )
            .strong()
            .size(11.5)
            .color(crate::ui::theme::rgb(p.ink_primary)),
        );
        let (save_text, save_accent) = if self.input_edit.is_some() {
            (
                tr(
                    "参数文本尚未提交；配方尚未保存",
                    "Pending text edits uncommitted; recipe unsaved",
                ),
                crate::ui::theme::DomainAccent::Warn,
            )
        } else if self.authoring.is_dirty() {
            (
                tr("配方尚未保存", "Recipe unsaved"),
                crate::ui::theme::DomainAccent::Warn,
            )
        } else {
            (
                tr(
                    "配方已保存；世界结果不保存在项目中",
                    "Recipe saved (world rebuilds from recipe on reopen)",
                ),
                crate::ui::theme::DomainAccent::Ok,
            )
        };
        ui.horizontal(|ui| {
            crate::ui::theme::paint_dot(ui, save_accent.color(p), 2.5);
            ui.label(
                egui::RichText::new(save_text)
                    .size(11.0)
                    .color(crate::ui::theme::rgb(p.ink_secondary)),
            );
        });
        if let Some(token) = self.published_world_token {
            let build_stamp = self.authoring.capture_build_stamp();
            let (map_text, map_accent) = if self.input_edit.is_some()
                || self.preview_minerals.is_some()
                || token.epoch != build_stamp.epoch
                || token.recipe_id != build_stamp.terrain_recipe_id
            {
                (
                    tr(
                        "参数已修改，地图仍为上次有效结果",
                        "Parameters changed; map shows last published world",
                    ),
                    crate::ui::theme::DomainAccent::Warn,
                )
            } else {
                (
                    tr(
                        "地图对应当前已提交配方",
                        "Map matches the current committed recipe",
                    ),
                    crate::ui::theme::DomainAccent::Ok,
                )
            };
            ui.horizontal(|ui| {
                crate::ui::theme::paint_dot(ui, map_accent.color(p), 2.5);
                ui.label(
                    egui::RichText::new(map_text)
                        .size(11.0)
                        .color(crate::ui::theme::rgb(p.ink_secondary)),
                );
            });
        }
        if self.pending_open_build.is_some() && self.world_build.is_some() {
            ui.label(tr(
                "项目已打开，正在等待旧构建退出后生成",
                "Project opened; waiting for previous build to finish",
            ));
        } else if self.project_ui.path.is_some()
            && self.world_build.as_ref().is_some_and(|build| {
                build.token.epoch == self.authoring.capture_save().epoch
                    && self.authoring.accepts(build.token)
                    && !build.cancellation.is_cancelled()
            })
        {
            ui.label(tr(
                "项目已打开，正在按已提交的配方生成",
                "Project opened; generating from committed recipe",
            ));
        }
        if let Some(status) = &self.project_ui.status {
            ui.label(
                egui::RichText::new(status)
                    .size(11.5)
                    .color(crate::ui::theme::rgb(p.ink_muted)),
            );
        }
        if let Some(path) = self.project_ui.conflict_path.clone() {
            ui.colored_label(
                crate::ui::theme::rgb(p.status_warn),
                tr(
                    "磁盘文件已存在或已被修改；可以另存为，或检查后明确覆盖。",
                    "File exists or changed on disk; Save As or inspect to overwrite.",
                ),
            );
            ui.horizontal_wrapped(|ui| {
                if crate::ui::theme::secondary_button(ui, true, tr("另存为…", "Save As…")).clicked()
                {
                    self.request_save_as_dialog(ctx);
                }
                if crate::ui::theme::secondary_button(
                    ui,
                    true,
                    tr("检查磁盘版本以确认覆盖", "Inspect Disk File to Overwrite"),
                )
                .clicked()
                {
                    self.start_project_io(path, None, IoTask::InspectOverwrite, ctx);
                }
            });
        }
    }
}

fn release_project_text_focus(ctx: &egui::Context) {
    if let Some(id) = ctx.memory(|memory| memory.focused()) {
        ctx.data_mut(|data| data.remove::<String>(id));
        ctx.memory_mut(|memory| memory.surrender_focus(id));
    }
}

fn same_existing_path(source: &std::path::Path, target: &std::path::Path) -> bool {
    match (source.canonicalize(), target.canonicalize()) {
        (Ok(source), Ok(target)) => {
            #[cfg(windows)]
            {
                source
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&target.to_string_lossy())
            }
            #[cfg(not(windows))]
            {
                source == target
            }
        }
        _ => source == target,
    }
}

fn compatibility_label(component: &str) -> &'static str {
    match component {
        "pipeline" => tr("生成管线", "Generation pipeline"),
        "recipe format" => tr("配方文件格式", "Recipe file format"),
        "product recipe version" => tr("生成规则版本", "Product recipe version"),
        "stage namespace/id/version" => tr("生成阶段版本", "Stage version"),
        "profile resolution plan" => tr("质量档位与分辨率方案", "Quality & resolution plan"),
        "fixed model/rule/dependency content" => {
            tr("模型、规则或依赖内容", "Model, rule, or dependency content")
        }
        _ => tr("生成身份", "Generator identity"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncommitted_text_cannot_display_saved_recipe() {
        let mut app = TemplateApp::default();
        app.authoring.mark_saved(app.authoring.capture_save());
        app.input_edit = Some(app.authoring.draft().clone());
        assert!(app.project_is_dirty());
    }

    #[test]
    fn exit_with_transient_input_requires_unsaved_confirmation() {
        let mut app = TemplateApp::default();
        app.authoring.mark_saved(app.authoring.capture_save());
        app.input_edit = Some(app.authoring.draft().clone());
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            app.dispatch_project_action(ProjectAction::Exit, ctx);
        });
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
    }

    fn attach_io(
        app: &mut TemplateApp,
        saving: bool,
    ) -> std::sync::mpsc::Sender<ProjectIoCompletion> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let stamp = app.authoring.capture_save();
        app.project_ui.next_io_id += 1;
        app.project_ui.io = Some(PendingProjectIo {
            timing: None,
            id: app.project_ui.next_io_id,
            epoch: stamp.epoch,
            revision: app.authoring.revision(),
            save_stamp: saving.then_some(stamp),
            path: PathBuf::from("C:/项目 带空格.sekai"),
            receiver,
            worker: None,
        });
        sender
    }

    fn saved(app: &TemplateApp) -> ProjectIoCompletion {
        let io = app.project_ui.io.as_ref().unwrap();
        let bytes = super::super::project_file::encode_project(
            &ProjectFile::new(app.authoring.draft().clone()).unwrap(),
        )
        .unwrap();
        ProjectIoCompletion {
            id: io.id,
            epoch: io.epoch,
            result: Ok(ProjectIoOutcome::Saved(SaveReceipt {
                path: io.path.clone(),
                disk_stamp: super::super::project_io::stamp_for_test(&bytes),
                backup: None,
            })),
        }
    }

    #[test]
    fn save_a_completion_retains_edit_b_and_does_not_continue_exit() {
        let mut app = TemplateApp::default();
        let sender = attach_io(&mut app, true);
        let completion = saved(&app);
        app.project_ui.after_save = Some((completion.epoch, ProjectAction::Exit));
        let mut edit = app.authoring.draft().clone();
        edit.world_seed += 1;
        app.authoring.commit("B".into(), edit).unwrap();
        sender.send(completion).unwrap();
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| app.poll_project_io(ctx));
        assert!(app.authoring.is_dirty());
        assert!(!app.project_ui.exit_approved);
        assert!(app.project_ui.confirmation.is_some());
        assert!(!output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close));
    }

    #[test]
    fn stale_save_cannot_bind_a_new_session() {
        let mut app = TemplateApp::default();
        let sender = attach_io(&mut app, true);
        let completion = saved(&app);
        app.authoring
            .reset_project(app.authoring.draft().clone(), false)
            .unwrap();
        sender.send(completion).unwrap();
        app.poll_project_io(&egui::Context::default());
        assert!(app.authoring.is_dirty());
        assert!(app.project_ui.path.is_none());
        assert!(app.project_ui.disk_stamp.is_none());
    }

    #[test]
    fn save_failure_aborts_pending_open_and_exit() {
        for action in [
            ProjectAction::Open(PathBuf::from("C:/next.sekai")),
            ProjectAction::Exit,
        ] {
            let mut app = TemplateApp::default();
            let sender = attach_io(&mut app, true);
            let io = app.project_ui.io.as_ref().unwrap();
            let (id, epoch) = (io.id, io.epoch);
            app.project_ui.after_save = Some((epoch, action));
            sender
                .send(ProjectIoCompletion {
                    id,
                    epoch,
                    result: Err(ProjectIoError::Write {
                        source: std::io::Error::other("full"),
                        recovery_paths: vec![],
                    }),
                })
                .unwrap();
            app.poll_project_io(&egui::Context::default());
            assert!(app.authoring.is_dirty());
            assert!(app.project_ui.after_save.is_none());
            assert!(!app.project_ui.exit_approved);
            assert!(app.project_ui.path.is_none());
            assert!(app.project_ui.status.as_ref().unwrap().contains("保存失败"));
        }
    }

    fn loaded(app: &TemplateApp) -> LoadedProject {
        LoadedProject {
            file: ProjectFile::new(app.authoring.draft().clone()).unwrap(),
            disk_stamp: super::super::project_io::stamp_for_test(b"fixture"),
        }
    }

    #[test]
    fn wonders_history_keeps_pending_terrain_build() {
        let mut app = TemplateApp::default();
        let ctx = egui::Context::default();
        let token = app.authoring.begin_build();
        let mut inputs = app.authoring.draft().clone();
        inputs
            .world_rules
            .apply_preset(crate::rules::WorldSettingPreset::RealisticNoMagic)
            .unwrap();
        app.authoring.commit("preset".into(), inputs).unwrap();
        for action in [ProjectAction::Undo, ProjectAction::Redo] {
            app.dispatch_project_action(action, &ctx);
            assert!(app.authoring.accepts(token));
        }
    }

    #[test]
    fn wonders_legacy_format_requires_upgrade_even_with_current_generator() {
        let mut app = TemplateApp::default();
        let mut old = loaded(&app);
        old.file.format_version = 5;
        app.receive_open_project(PathBuf::from("C:/original.sekai"), old);
        assert!(app.project_ui.confirmation.is_some());
        assert!(app.pending_open_build.is_none());
    }

    #[test]
    fn compatibility_confirmation_precedes_session_reset_and_generation() {
        for platform in [true, false] {
            let mut app = TemplateApp::default();
            let before = app.authoring.capture_save();
            let mut loaded = loaded(&app);
            if platform {
                loaded.file.generator.float_platform_canary[0] ^= 1;
            } else {
                loaded.file.generator.product_recipe_version += 1;
            }
            app.receive_open_project(PathBuf::from("C:/original.sekai"), loaded);
            assert_eq!(app.authoring.capture_save(), before);
            assert!(app.pending_open_build.is_none());
            assert!(app.world_build.is_none());
            app.resolve_project_confirmation(ConfirmationChoice::Cancel, &egui::Context::default());
            assert_eq!(app.authoring.capture_save(), before);
            assert!(app.pending_open_build.is_none());
        }
    }

    #[test]
    fn explicit_upgrade_is_unsaved_unbound_and_preserves_source_identity() {
        let mut app = TemplateApp::default();
        let mut loaded = loaded(&app);
        loaded.file.generator.product_recipe_version += 1;
        let old = loaded.file.generator.clone();
        let path = PathBuf::from("C:/original.sekai");
        app.receive_open_project(path.clone(), loaded);
        app.resolve_project_confirmation(ConfirmationChoice::Continue, &egui::Context::default());
        assert!(app.authoring.is_dirty());
        assert!(app.project_ui.path.is_none());
        assert!(app.project_ui.disk_stamp.is_none());
        assert_eq!(app.project_ui.upgraded_from, Some(old));
        assert_eq!(app.project_ui.protected_source, Some(path));
        assert!(app.pending_open_build.is_some());
    }

    #[test]
    fn confirmed_platform_open_retains_binding_without_claiming_bitwise_restore() {
        let mut app = TemplateApp::default();
        let mut loaded = loaded(&app);
        loaded.file.generator.float_platform_canary[0] ^= 1;
        app.receive_open_project(PathBuf::from("C:/original.sekai"), loaded);
        app.resolve_project_confirmation(ConfirmationChoice::Continue, &egui::Context::default());
        assert!(!app.authoring.is_dirty());
        assert!(app.project_ui.path.is_some());
        assert!(app.project_ui.status.as_ref().unwrap().contains("跨平台"));
        assert!(app.pending_open_build.is_some());
    }

    #[test]
    fn save_rejects_uncommitted_text_and_leaves_session_dirty() {
        let mut app = TemplateApp::default();
        app.input_edit = Some(app.authoring.draft().clone());
        app.dispatch_project_action(
            ProjectAction::SaveAs(PathBuf::from("C:/未提交.sekai")),
            &egui::Context::default(),
        );
        assert!(app.project_ui.io.is_none());
        assert!(app.project_is_dirty());
        assert!(app
            .project_ui
            .status
            .as_ref()
            .unwrap()
            .contains("提交或取消"));
    }

    #[test]
    fn io_id_mismatch_cannot_bind_or_mark_saved() {
        let mut app = TemplateApp::default();
        let sender = attach_io(&mut app, true);
        let mut completion = saved(&app);
        completion.id += 1;
        sender.send(completion).unwrap();
        app.poll_project_io(&egui::Context::default());
        assert!(app.authoring.is_dirty());
        assert!(app.project_ui.path.is_none());
    }

    #[test]
    fn path_input_preserves_chinese_and_spaces_and_rejects_relative_paths() {
        let absolute = if cfg!(windows) {
            "C:/项目 文件/世界.sekai"
        } else {
            "/项目 文件/世界.sekai"
        };
        let mut state = ProjectUiState {
            path_text: absolute.into(),
            ..ProjectUiState::default()
        };
        assert_eq!(
            state.entered_path().unwrap(),
            PathBuf::from(&state.path_text)
        );
        state.path_text = "relative.sekai".into();
        assert!(state.entered_path().is_none());
    }

    #[test]
    fn old_epoch_confirmation_cannot_discard_new_session() {
        let mut app = TemplateApp::default();
        app.dispatch_project_action(ProjectAction::Exit, &egui::Context::default());
        app.authoring
            .reset_project(app.authoring.draft().clone(), false)
            .unwrap();
        app.resolve_project_confirmation(ConfirmationChoice::Discard, &egui::Context::default());
        assert!(!app.project_ui.exit_approved);
    }

    #[test]
    fn open_completion_and_compatibility_choice_recheck_edits_since_authorization() {
        for waiting_on_confirmation in [false, true] {
            let mut app = TemplateApp::default();
            app.authoring.mark_saved(app.authoring.capture_save());
            let epoch = app.authoring.capture_save().epoch;
            let mut loaded = loaded(&app);
            loaded.file.inputs.world_seed = 999;
            loaded.file.generator = current_generator_identity(&loaded.file.inputs).unwrap();
            if waiting_on_confirmation {
                loaded.file.generator.float_platform_canary[0] ^= 1;
                app.receive_open_project(PathBuf::from("C:/opened.sekai"), loaded);
            } else {
                let sender = attach_io(&mut app, false);
                let io = app.project_ui.io.as_ref().unwrap();
                sender
                    .send(ProjectIoCompletion {
                        id: io.id,
                        epoch,
                        result: Ok(ProjectIoOutcome::Opened(Box::new(loaded))),
                    })
                    .unwrap();
            }
            let mut changed = app.authoring.draft().clone();
            changed.world_seed = 717;
            app.authoring
                .commit("edit while waiting".into(), changed)
                .unwrap();
            if waiting_on_confirmation {
                app.resolve_project_confirmation(
                    ConfirmationChoice::Continue,
                    &egui::Context::default(),
                );
            } else {
                app.poll_project_io(&egui::Context::default());
            }
            assert_eq!(app.authoring.capture_save().epoch, epoch);
            assert_eq!(app.authoring.draft().world_seed, 717);
            assert!(app.authoring.is_dirty());
            assert!(app.pending_open_build.is_none());
            assert!(matches!(
                app.project_ui.confirmation.as_ref().unwrap().kind,
                ConfirmationKind::Unsaved(ProjectAction::Open(_))
            ));
        }
    }

    fn wait_io(app: &mut TemplateApp, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.project_ui.io.is_some() {
            app.poll_project_io(ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "short file worker timed out"
            );
            std::thread::yield_now();
        }
    }

    // Real file-worker coverage is one tiny recipe, never a generated-world fixture.
    #[test]
    fn native_worker_save_open_and_confirmed_overwrite_preserve_recipe_identity() {
        let directory = std::env::temp_dir().join(format!(
            "sekai-t5-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("中文 配方.sekai");
        let ctx = egui::Context::default();
        let mut app = TemplateApp::default();
        app.dispatch_project_action(ProjectAction::SaveAs(path.clone()), &ctx);
        let captured = app.project_ui.io.as_ref().unwrap().save_stamp.unwrap();
        wait_io(&mut app, &ctx);
        assert!(!app.authoring.is_dirty(), "{:?}", app.project_ui.status);
        assert_eq!(app.project_ui.path, Some(path.clone()));
        assert_eq!(app.authoring.capture_save(), captured);
        let mut external = ProjectFile::new(app.authoring.draft().clone()).unwrap();
        external.inputs.world_seed += 1;
        external.generator = current_generator_identity(&external.inputs).unwrap();
        std::fs::write(
            &path,
            super::super::project_file::encode_project(&external).unwrap(),
        )
        .unwrap();
        app.dispatch_project_action(ProjectAction::Save, &ctx);
        wait_io(&mut app, &ctx);
        assert_eq!(app.project_ui.conflict_path, Some(path.clone()));
        app.start_project_io(path.clone(), None, IoTask::InspectOverwrite, &ctx);
        wait_io(&mut app, &ctx);
        app.resolve_project_confirmation(ConfirmationChoice::Continue, &ctx);
        wait_io(&mut app, &ctx);
        assert!(app
            .project_ui
            .status
            .as_ref()
            .unwrap()
            .contains("旧配方备份"));
        assert_eq!(
            read_project(&path).unwrap().file.inputs,
            *app.authoring.draft()
        );
        app.dispatch_project_action(ProjectAction::Open(path.clone()), &ctx);
        wait_io(&mut app, &ctx);
        assert!(app.pending_open_build.is_some());
        assert!(!app.authoring.is_dirty());
        app.dispatch_project_action(ProjectAction::CancelBuild, &ctx);
        assert!(app.pending_open_build.is_none());
        // This directory is unique to this test and contains only its own recipe/backup.
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn upgrade_save_cannot_overwrite_windows_case_or_canonical_source_alias() {
        let directory = std::env::temp_dir().join(format!(
            "sekai-t5-source-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("Original.sekai");
        let original = ProjectFile::new(AuthorInputs::default()).unwrap();
        save_project(&path, &original, SaveExpectation::NewFile).unwrap();
        let before = std::fs::read(&path).unwrap();
        let ctx = egui::Context::default();
        let mut app = TemplateApp::default();
        app.project_ui.protected_source = Some(path.clone());
        #[cfg(windows)]
        let alias = directory.join(".").join("original.sekai");
        #[cfg(not(windows))]
        let alias = directory.join(".").join("Original.sekai");
        app.start_project_save(
            alias,
            Some(SaveExpectation::ConfirmedOverwrite(
                read_project(&path).unwrap().disk_stamp,
            )),
            &ctx,
        );
        wait_io(&mut app, &ctx);
        assert!(app.authoring.is_dirty());
        assert!(app.project_ui.path.is_none());
        assert!(app.project_ui.status.as_ref().unwrap().contains("其他路径"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn actual_open_update_waits_for_old_worker_then_starts_once_and_never_retries_cancel() {
        use super::super::{prepare_pending_world_build, WorldBuildCompletion};
        let mut app = TemplateApp::default();
        let old_token = app.authoring.begin_build();
        let (sender, receiver) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (_, mut pending) = prepare_pending_world_build(
            super::super::WorldPipeline::LegacyFoundation,
            crate::engine::MemoryStageCache::new(),
            receiver,
            (old_token, crate::engine::BuildCancellation::new()),
            false,
        );
        pending.worker = Some(std::thread::spawn(move || {
            sender
                .send(WorldBuildCompletion {
                    token: old_token,
                    result: Err("old worker exit".into()),
                    stage_cache: crate::engine::MemoryStageCache::new(),
                    formation_geometry: None,
                    amplified: None,
                })
                .unwrap();
            blocked.recv().unwrap();
        }));
        app.world_build = Some(pending);
        let mut loaded = loaded(&app);
        loaded.file.inputs.spherical_space_spec.target_cell_count = 162;
        loaded.file.generator = current_generator_identity(&loaded.file.inputs).unwrap();
        app.receive_open_project(PathBuf::from("C:/new.sekai"), loaded);
        let epoch = app.authoring.capture_save().epoch;
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
            });
        }
        assert_eq!(app.world_build.as_ref().unwrap().token, old_token);
        assert_eq!(app.pending_open_build.unwrap().epoch, epoch);
        assert!(app
            .world_build
            .as_ref()
            .unwrap()
            .cancellation
            .is_cancelled());
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while app
            .world_build
            .as_ref()
            .is_some_and(|build| build.token.epoch == old_token.epoch)
        {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
            });
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let token = app.world_build.as_ref().unwrap().token;
        assert_eq!(token.epoch, epoch);
        assert!(app.pending_open_build.is_none());
        assert!(!app.try_start_open_build());
        assert_eq!(app.world_build.as_ref().unwrap().token, token);
        app.dispatch_project_action(ProjectAction::CancelBuild, &ctx);
        while app.world_build.is_some() {
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_world_build(ctx));
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!app.try_start_open_build());
        assert!(app.spherical_presentation.read_resource(Option::is_none));
    }

    #[test]
    fn file_shortcuts_emit_expected_actions_and_yield_to_focused_text_edit() {
        let mut app = TemplateApp::default();
        let cmd = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        let cmd_shift = egui::Modifiers { shift: true, ..cmd };
        let cmd_alt = egui::Modifiers { alt: true, ..cmd };
        let cases = [
            (cmd, egui::Key::N, Some(ProjectAction::New)),
            (cmd, egui::Key::O, Some(ProjectAction::OpenDialog)),
            (cmd, egui::Key::S, Some(ProjectAction::Save)),
            (cmd_shift, egui::Key::S, Some(ProjectAction::SaveAsDialog)),
            (cmd_alt, egui::Key::N, None),
            (cmd_alt, egui::Key::O, None),
            (cmd_alt, egui::Key::S, None),
        ];

        // A whole shortcut, including Ctrl release, can fit in one frame. Pair the
        // key events so a subsequent Save As is not interpreted as a held S key.
        let chord = |key, modifiers| egui::RawInput {
            events: [true, false]
                .into_iter()
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .collect(),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        for (modifiers, key, expected) in &cases {
            let mut got = None;
            let _ = ctx.run(chord(*key, *modifiers), |ctx| {
                got = app.project_shortcut(ctx);
            });
            assert_eq!(&got, expected, "unexpected shortcut result for {key:?}");
        }

        // Focus a TextEdit widget and confirm file shortcuts are suppressed.
        let mut text = String::from("seed");
        let text_id = egui::Id::new("shortcut_focus_probe");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
                resp.request_focus();
            });
        });
        for (modifiers, key, _) in &cases[..4] {
            let mut got = None;
            let _ = ctx.run(chord(*key, *modifiers), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
                });
                assert!(ctx.wants_keyboard_input());
                got = app.project_shortcut(ctx);
            });
            assert_eq!(got, None, "focused TextEdit must suppress shortcut {key:?}");
        }

        app.dispatch_project_action(ProjectAction::OpenDialog, &ctx);
        assert!(matches!(app.project_ui.path_dialog, Some(PathDialog::Open)));
        app.dispatch_project_action(ProjectAction::SaveAsDialog, &ctx);
        assert!(matches!(
            app.project_ui.path_dialog,
            Some(PathDialog::SaveAs)
        ));
    }

    #[test]
    fn escape_cancels_project_dialogs_one_layer_at_a_time_and_consumes_key() {
        let mut app = TemplateApp::default();
        assert!(app.project_is_dirty());
        let ctx = egui::Context::default();
        app.dispatch_project_action(ProjectAction::New, &ctx);
        assert!(app.project_ui.confirmation.is_some());

        let epoch = app.authoring.capture_save().epoch;
        app.project_ui.path_dialog = Some(PathDialog::SaveAs);
        app.project_ui.after_save = Some((epoch, ProjectAction::New));

        let escape_input = || egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..egui::RawInput::default()
        };

        // First Escape dismisses path_dialog without cancelling confirmation.
        let mut leaked_after_path = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let mut actions = Vec::new();
            app.show_project_dialogs(ctx, &mut actions);
            leaked_after_path = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(!leaked_after_path, "Escape must be consumed by path_dialog");
        assert!(app.project_ui.path_dialog.is_none());
        assert!(app.project_ui.after_save.is_none());
        assert!(app.project_ui.confirmation.is_some());

        // Second Escape cancels the confirmation dialog and consumes Escape.
        let mut leaked_after_confirm = true;
        let _ = ctx.run(escape_input(), |ctx| {
            let mut actions = Vec::new();
            app.show_project_dialogs(ctx, &mut actions);
            leaked_after_confirm = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        });
        assert!(
            !leaked_after_confirm,
            "Escape must be consumed by confirmation dialog"
        );
        assert!(app.project_ui.confirmation.is_none());
    }
}

#[derive(Clone)]
struct IoTiming {
    started_at: std::time::Instant,
    operation: &'static str,
    duration: std::sync::Arc<std::sync::OnceLock<std::time::Duration>>,
}

impl IoTiming {
    fn emit(&self, outcome: &str) {
        super::emit_runtime_line(&io_timing_line(
            self.operation,
            outcome,
            self.started_at.elapsed(),
            self.duration.get().copied(),
        ));
    }
}

fn io_timing_line(
    operation: &str,
    outcome: &str,
    elapsed: std::time::Duration,
    duration: Option<std::time::Duration>,
) -> String {
    format!("SEKAI_PROJECT_IO operation={operation} outcome={outcome} request_elapsed_s={:.6} worker_operation_s={:?} validation=included source=native_io", elapsed.as_secs_f64(), duration.map(|duration| duration.as_secs_f64()))
}
#[cfg(test)]
mod timing_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn io_timing_keeps_worker_duration_separate_from_request_elapsed() {
        let line = io_timing_line(
            "read_and_decode",
            "completed",
            Duration::from_secs(5),
            Some(Duration::from_secs(2)),
        );
        assert!(line.contains("request_elapsed_s=5.000000"));
        assert!(line.contains("worker_operation_s=Some(2.0)"));
        assert!(line.contains("operation=read_and_decode outcome=completed"));
    }

    #[test]
    fn actual_small_save_and_open_carry_read_timing_into_one_shot_intent() {
        let mut app = TemplateApp::default();
        let mut inputs = app.authoring.draft().clone();
        inputs.spherical_space_spec.target_cell_count = 162;
        app.authoring = super::super::AuthoringSession::new(inputs).unwrap();
        app.frame_sampler.start(0.0);
        let path = std::env::temp_dir().join(format!(
            "sekai-phase-a-io-timing-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let ctx = egui::Context::default();
        let file = ProjectFile::new(app.authoring.draft().clone()).unwrap();
        app.start_project_io(
            path.clone(),
            Some(app.authoring.capture_save()),
            IoTask::Save(Box::new(file), SaveExpectation::NewFile),
            &ctx,
        );
        app.project_ui
            .io
            .as_mut()
            .unwrap()
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap();
        app.poll_project_io(&ctx);
        assert_eq!(app.project_ui.path.as_ref(), Some(&path));
        app.start_project_io(path.clone(), None, IoTask::Read, &ctx);
        app.project_ui
            .io
            .as_mut()
            .unwrap()
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap();
        app.poll_project_io(&ctx);
        std::fs::remove_file(&path).unwrap();
        let intent = app.pending_open_build.unwrap();
        assert!(
            intent.timing.is_some(),
            "real read/decode must survive as open origin timing"
        );
        assert!(
            app.world_build.is_none(),
            "IO timing must not trigger an extra world build"
        );
        assert!(app.try_start_open_build());
        assert_eq!(
            app.build_observation.as_ref().unwrap().started_at,
            intent.timing.unwrap().started_at
        );
        app.cancel_world_build();
        app.world_build
            .as_mut()
            .unwrap()
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap();
    }
}
