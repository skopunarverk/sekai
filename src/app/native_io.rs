//! Zero-dependency native OS file dialogs, error alerts, user-scoped export directories,
//! atomic multi-file bundle writes, and file-manager reveal helpers.
//!
//! - **Windows**: Win32 `shell32.dll` (`SHGetKnownFolderPath`), `comdlg32.dll`
//!   (`GetOpenFileNameW` / `GetSaveFileNameW` / `CommDlgExtendedError`), and `user32.dll`
//!   (`MessageBoxW`) with full UTF-16 Unicode path support.
//! - **macOS**: built-in `osascript` native Finder file dialogs and alert sheets.
//! - **Linux / SteamOS**: `zenity` or `kdialog` when installed, falling back to non-overwriting
//!   exclusive filenames under `~/Documents/Sekai/<subdir>`.
//! - **Android**: app-scoped storage, in-app recipe picker and system clipboard.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "android")]
use std::sync::OnceLock;

use crate::ui::i18n::tr;

#[cfg(target_os = "android")]
static ANDROID_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Registers the Android app-specific writable data root (`external_data_path` or
/// `internal_data_path`) before the UI loop starts so exports and recipes land in
/// `<app_files>/Sekai/<subdir>` without requiring storage runtime permissions.
#[cfg(target_os = "android")]
pub fn register_android_data_dir(dir: PathBuf) {
    let _ = ANDROID_DATA_DIR.set(dir);
}

/// Outcome of requesting a native OS open/save file dialog.
#[cfg_attr(
    target_os = "android",
    expect(dead_code, reason = "Android only returns Unavailable")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NativeDialogOutcome {
    /// User chose a destination or source path.
    Picked(PathBuf),
    /// User cancelled the native dialog.
    Cancelled,
    /// Host environment has no native file chooser available (or the OS dialog failed).
    Unavailable,
}

/// Returns a writable user-owned default directory (`<Documents>/Sekai/<subdir>`).
///
/// Uses Win32 `SHGetKnownFolderPath(FOLDERID_Documents)` on Windows so redirected Documents
/// folders work properly, and falls back to `USERPROFILE/Documents` or `HOME/Documents`.
#[must_use]
pub(crate) fn default_export_dir(subdir: &str) -> PathBuf {
    let base = user_documents_dir()
        .map(|docs| docs.join("Sekai"))
        .unwrap_or_else(|| std::env::temp_dir().join("sekai-exports"));
    if subdir.is_empty() {
        base
    } else {
        base.join(subdir)
    }
}

fn user_documents_dir() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = ANDROID_DATA_DIR.get() {
            if !dir.as_os_str().is_empty() {
                return Some(dir.clone());
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(docs) = win32_dialogs::known_documents_dir() {
            return Some(docs);
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            if !profile.is_empty() {
                return Some(PathBuf::from(profile).join("Documents"));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join("Documents"));
        }
    }
    None
}

/// Opens a native file picker for `.sekai.json` project recipe files.
#[cfg_attr(test, allow(dead_code))]
#[must_use]
pub(crate) fn pick_open_project_path(initial_dir: Option<&Path>) -> NativeDialogOutcome {
    let dir = existing_dir_or_create(initial_dir, "projects");
    let title = tr("打开 Sekai 配方", "Open Sekai Recipe");
    let filter_label = tr("Sekai 配方 (*.sekai.json)", "Sekai Recipe (*.sekai.json)");
    native_open_file(title, dir.as_deref(), filter_label, &["sekai.json", "json"])
}

/// Opens a native file picker for PNG/JPEG terrain contour masks and grayscale heightmaps.
#[cfg_attr(test, allow(dead_code))]
#[must_use]
pub(crate) fn pick_open_terrain_image_path() -> NativeDialogOutcome {
    let dir = existing_dir_or_create(None, "maps");
    let title = tr(
        "导入地形轮廓图 / 灰度高度图",
        "Import Terrain Contour / Heightmap",
    );
    let filter_label = tr(
        "图像文件 (*.png, *.jpg, *.jpeg)",
        "Image Files (*.png, *.jpg, *.jpeg)",
    );
    native_open_file(title, dir.as_deref(), filter_label, &["png", "jpg", "jpeg"])
}

/// Opens a native save dialog for `.sekai.json` project recipe files.
///
/// Leaves default OS extension unset so bare filenames always receive `.sekai.json` consistently
/// (matching the Steam Auto-Cloud `*.sekai.json` pattern) rather than `.json`.
#[cfg_attr(test, allow(dead_code))]
#[must_use]
pub(crate) fn pick_save_project_path(
    initial_dir: Option<&Path>,
    default_name: &str,
) -> NativeDialogOutcome {
    let dir = existing_dir_or_create(initial_dir, "projects");
    let title = tr("保存 Sekai 配方", "Save Sekai Recipe");
    let filter_label = tr("Sekai 配方 (*.sekai.json)", "Sekai Recipe (*.sekai.json)");
    match native_save_file(
        title,
        dir.as_deref(),
        default_name,
        filter_label,
        &["sekai.json"],
        None,
    ) {
        NativeDialogOutcome::Picked(path) => {
            NativeDialogOutcome::Picked(ensure_sekai_json_extension(path))
        }
        other => other,
    }
}

/// Opens a native save dialog for exported maps, heightmaps, city plans, or JSON data.
///
/// Returns `Ok(Some(path))` when picked, `Ok(None)` when cancelled, or `Err(msg)` when a host
/// lacks a native dialog and all unique fallback names in `<Documents>/Sekai/<subdir>/` are occupied.
pub(crate) fn pick_save_export_path(
    title: &str,
    subdir: &str,
    default_name: &str,
    filter_name: &str,
    extensions: &[&str],
) -> Result<Option<PathBuf>, String> {
    let dir = existing_dir_or_create(None, subdir);
    let def_ext = extensions.first().copied();
    match native_save_file(
        title,
        dir.as_deref(),
        default_name,
        filter_name,
        extensions,
        def_ext,
    ) {
        NativeDialogOutcome::Picked(raw_path) => {
            let normalized = ensure_extension(raw_path.clone(), def_ext);
            if normalized != raw_path && normalized.exists() {
                let confirm_title = tr("确认覆盖已有文件", "Confirm Overwrite");
                let confirm_msg = if crate::ui::i18n::is_english() {
                    format!(
                        "The file '{}' already exists after adding the default extension. Overwrite it?",
                        normalized.display()
                    )
                } else {
                    format!(
                        "自动补全扩展名后的目标文件“{}”已存在，是否覆盖？",
                        normalized.display()
                    )
                };
                if !confirm_overwrite_dialog(confirm_title, &confirm_msg) {
                    return Ok(None);
                }
            }
            Ok(Some(normalized))
        }
        NativeDialogOutcome::Cancelled => Ok(None),
        NativeDialogOutcome::Unavailable => {
            let base = dir.unwrap_or_else(|| default_export_dir(subdir));
            if let Err(err) = std::fs::create_dir_all(&base) {
                return Err(format!("{err}"));
            }
            allocate_unique_path(&base, default_name)
                .map(Some)
                .map_err(|err| format!("{err}"))
        }
    }
}

/// Asks the user for explicit Yes/No confirmation before overwriting companion files.
///
/// Returns `false` when no native alert dialog is available (safe non-destructive default).
#[must_use]
pub(crate) fn confirm_overwrite_dialog(title: &str, message: &str) -> bool {
    #[cfg(test)]
    {
        let _ = (title, message);
        false
    }
    #[cfg(not(test))]
    {
        #[cfg(target_os = "windows")]
        {
            win32_dialogs::message_box_yes_no(title, message)
        }
        #[cfg(target_os = "macos")]
        {
            let script = format!(
                "display dialog \"{}\" with title \"{}\" buttons {{\"Cancel\", \"Overwrite\"}} default button \"Cancel\"",
                escape_applescript(message),
                escape_applescript(title)
            );
            std::process::Command::new("osascript")
                .arg("-e")
                .arg(script)
                .output()
                .ok()
                .is_some_and(|o| {
                    o.status.success() && String::from_utf8_lossy(&o.stdout).contains("Overwrite")
                })
        }
        #[cfg(target_os = "android")]
        {
            let _ = (title, message);
            false
        }
        #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
        {
            if let Ok(status) = std::process::Command::new("zenity")
                .args(["--question", "--title", title, "--text", message])
                .status()
            {
                return status.success();
            }
            if let Ok(status) = std::process::Command::new("kdialog")
                .args(["--title", title, "--yesno", message])
                .status()
            {
                return status.success();
            }
            false
        }
    }
}

/// Writes a single- or multi-file export bundle safely inside an exclusively owned per-batch
/// staging directory on the target volume, backing up pre-existing destinations before replacing
/// them and rolling back in reverse order on any error.
///
/// Because each invocation creates its own exclusive staging directory via atomic `create_dir`,
/// pre-existing temp files or recovery backups from prior runs are never overwritten or deleted.
pub(crate) fn write_files_staged(files: &[(PathBuf, &[u8])]) -> Result<(), std::io::Error> {
    use std::io::Write as _;

    // Phase 0: reject directory targets up front and ensure all parent directories exist.
    for (dest, _) in files {
        if dest.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("destination path is a directory: {}", dest.display()),
            ));
        }
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
    }

    // Create one exclusively owned staging directory per distinct destination parent directory.
    let mut stage_dirs: Vec<(PathBuf, PathBuf)> = Vec::new(); // (parent, stage_dir)
    let mut item_stage_dir: Vec<usize> = Vec::with_capacity(files.len());
    for (dest, _) in files {
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        if let Some(pos) = stage_dirs.iter().position(|(p, _)| *p == parent) {
            item_stage_dir.push(pos);
        } else {
            match create_exclusive_staging_dir(&parent) {
                Ok(dir) => {
                    let pos = stage_dirs.len();
                    stage_dirs.push((parent, dir));
                    item_stage_dir.push(pos);
                }
                Err(err) => {
                    for (_, dir) in &stage_dirs {
                        let _ = std::fs::remove_dir(dir);
                    }
                    return Err(err);
                }
            }
        }
    }

    // Phase 1: write every payload into our exclusive staging directory (`create_new`).
    let mut staged: Vec<(PathBuf, &Path, usize)> = Vec::with_capacity(files.len());
    for (idx, (dest, bytes)) in files.iter().enumerate() {
        let dir_idx = item_stage_dir[idx];
        let tmp_path = stage_dirs[dir_idx].1.join(format!("tmp-{idx}"));
        let write_res = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .and_then(|mut file| file.write_all(bytes));
        if let Err(err) = write_res {
            // Only remove files created inside our exclusively owned staging directories.
            let _ = std::fs::remove_file(&tmp_path);
            for (prev_tmp, _, _) in &staged {
                let _ = std::fs::remove_file(prev_tmp);
            }
            for (_, dir) in &stage_dirs {
                let _ = std::fs::remove_dir(dir);
            }
            return Err(err);
        }
        staged.push((tmp_path, dest.as_path(), dir_idx));
    }

    // Phase 2a: move every pre-existing destination into our exclusive staging dir FIRST.
    // On Windows, locked targets (e.g. share_mode(0)) fail here before any NEW file is exposed.
    let mut backups: Vec<(&Path, PathBuf)> = Vec::new();
    for (idx, (_, dest, dir_idx)) in staged.iter().enumerate() {
        if std::fs::symlink_metadata(dest).is_ok() {
            let bak_path = stage_dirs[*dir_idx].1.join(format!("bak-{idx}"));
            if let Err(err) = std::fs::rename(dest, &bak_path) {
                for (tmp_path, _, _) in &staged {
                    let _ = std::fs::remove_file(tmp_path);
                }
                let unrecovered = rollback_backups(&backups);
                cleanup_empty_stage_dirs(&stage_dirs);
                return Err(attach_recovery_note(err, &unrecovered));
            }
            backups.push((*dest, bak_path));
        }
    }

    // Phase 2b: commit every staged temp file into its clean destination slot.
    let mut committed: Vec<&Path> = Vec::with_capacity(staged.len());
    for (idx, (tmp_path, dest, _)) in staged.iter().enumerate() {
        if let Err(err) = std::fs::rename(tmp_path, dest) {
            for placed in committed.iter().rev() {
                let _ = std::fs::remove_file(placed);
            }
            for (rem_tmp, _, _) in &staged[idx..] {
                let _ = std::fs::remove_file(rem_tmp);
            }
            let unrecovered = rollback_backups(&backups);
            cleanup_empty_stage_dirs(&stage_dirs);
            return Err(attach_recovery_note(err, &unrecovered));
        }
        committed.push(*dest);
    }

    // Phase 3: all new files committed cleanly; remove our backups and empty staging dirs.
    for (_, bak_path) in backups {
        let _ = std::fs::remove_file(bak_path);
    }
    cleanup_empty_stage_dirs(&stage_dirs);
    Ok(())
}

fn create_exclusive_staging_dir(parent: &Path) -> Result<PathBuf, std::io::Error> {
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let pid = std::process::id();
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());

    for attempt in 0..1_024u32 {
        let candidate = parent.join(format!(".sekai-stage-{pid}-{nanos}-{seq}-{attempt}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "could not allocate exclusive staging directory in '{}'",
            parent.display()
        ),
    ))
}

fn cleanup_empty_stage_dirs(stage_dirs: &[(PathBuf, PathBuf)]) {
    // Only removes empty staging directories we created; any directory retaining an unrecovered
    // backup stays intact for manual recovery.
    for (_, dir) in stage_dirs {
        let _ = std::fs::remove_dir(dir);
    }
}

fn rollback_backups(backups: &[(&Path, PathBuf)]) -> Vec<PathBuf> {
    let mut unrecovered = Vec::new();
    for (dest, bak_path) in backups.iter().rev() {
        if std::fs::rename(bak_path, dest).is_err() {
            unrecovered.push(bak_path.clone());
        }
    }
    unrecovered
}

fn attach_recovery_note(err: std::io::Error, unrecovered: &[PathBuf]) -> std::io::Error {
    if unrecovered.is_empty() {
        return err;
    }
    let paths: Vec<String> = unrecovered
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    std::io::Error::new(
        err.kind(),
        format!(
            "{err} (backup files retained for manual recovery: {})",
            paths.join(", ")
        ),
    )
}

/// Allocates a non-existing path in `dir` based on `default_name`, appending `-2`, `-3`, etc.
/// when the base name already exists so fallback exports never silently clobber prior files.
pub(crate) fn allocate_unique_path(
    dir: &Path,
    default_name: &str,
) -> Result<PathBuf, std::io::Error> {
    let candidate = dir.join(default_name);
    if !candidate.exists() {
        return Ok(candidate);
    }
    let path_ref = Path::new(default_name);
    let stem = path_ref
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let ext = path_ref.extension().and_then(|s| s.to_str());
    for n in 2..=9_999u32 {
        let next_name = match ext {
            Some(ext) => format!("{stem}-{n}.{ext}"),
            None => format!("{stem}-{n}"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return Ok(next);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "all unique export filenames derived from '{default_name}' in '{}' are occupied",
            dir.display()
        ),
    ))
}

/// Displays a native OS error alert box (used when the graphics context fails to start in
/// GUI-only release builds without a console window).
pub fn show_fatal_error_dialog(title: &str, message: &str) {
    #[cfg(target_os = "windows")]
    {
        win32_dialogs::message_box_error(title, message);
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display alert \"{}\" message \"{}\" as critical",
            escape_applescript(title),
            escape_applescript(message)
        );
        let _ = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .status();
    }
    #[cfg(target_os = "android")]
    {
        log::error!("{title}: {message}");
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        let shown = std::process::Command::new("zenity")
            .args(["--error", "--title", title, "--text", message])
            .status()
            .is_ok_and(|s| s.success());
        if !shown {
            let _ = std::process::Command::new("kdialog")
                .args(["--title", title, "--error", message])
                .status();
        }
    }
}

fn existing_dir_or_create(preferred: Option<&Path>, fallback_subdir: &str) -> Option<PathBuf> {
    if let Some(dir) = preferred {
        if dir.is_dir() {
            return Some(dir.to_path_buf());
        }
    }
    let dir = default_export_dir(fallback_subdir);
    let _ = std::fs::create_dir_all(&dir);
    dir.is_dir().then_some(dir)
}

pub(super) fn ensure_sekai_json_extension(path: PathBuf) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if name.ends_with(".sekai.json") {
        path
    } else if let Some(stem) = name.strip_suffix(".json") {
        path.with_file_name(format!("{stem}.sekai.json"))
    } else {
        let mut s = path.into_os_string();
        s.push(".sekai.json");
        PathBuf::from(s)
    }
}

fn ensure_extension(path: PathBuf, default_ext: Option<&str>) -> PathBuf {
    let Some(ext) = default_ext else {
        return path;
    };
    if path.extension().is_some() {
        return path;
    }
    path.with_extension(ext)
}

/// Lists existing `.sekai.json` / `.json` recipe files inside `dir`, ordered newest-modified
/// first (with filename ascending as a deterministic tie-breaker) for in-app tablet/headless
/// recipe browsing.
#[must_use]
pub(super) fn list_saved_project_paths(dir: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = read_dir
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !path.extension()?.eq_ignore_ascii_case("json") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| (meta.modified().ok(), path))
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    entries.into_iter().map(|(_, path)| path).collect()
}

/// Returns the localized button caption for acting on an exported path (`Copy Path` on Android,
/// `Open Folder` on desktop OSes).
#[must_use]
pub(crate) fn export_path_action_label() -> &'static str {
    if cfg!(target_os = "android") {
        tr("复制路径", "Copy Path")
    } else {
        tr("打开文件夹", "Open Folder")
    }
}

/// Reveals `path` in the desktop OS file manager, or copies the exported file path to the
/// system clipboard on Android tablets where desktop file managers are absent.
pub(crate) fn reveal_or_copy_export_path(path: &Path) -> Option<String> {
    #[cfg(target_os = "android")]
    {
        let display = path.display().to_string();
        if let Err(err) = copy_android_path(&display) {
            log::error!("Android clipboard failed: {err}");
            return Some(tr("无法复制路径", "Could not copy path").to_owned());
        }
        Some(if crate::ui::i18n::is_english() {
            format!("Copied export path: {display}")
        } else {
            format!("已复制导出路径：{display}")
        })
    }
    #[cfg(not(target_os = "android"))]
    {
        reveal_in_file_manager(path)
            .err()
            .map(|err| format!("{}：{err}", tr("无法打开文件夹", "Could not open folder")))
    }
}

#[cfg(target_os = "android")]
fn copy_android_path(path: &str) -> jni::errors::Result<()> {
    use jni::objects::{JObject, JValue};

    let ctx = ndk_context::android_context();
    // SAFETY: android-activity owns the VM and the activity global reference for the
    // entire UI loop. Borrow the repr(transparent) JObject only during this action.
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
    let raw: jni::sys::jobject = ctx.context().cast();
    let activity = unsafe { &*std::ptr::from_ref(&raw).cast::<JObject<'static>>() };
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(16, |env| {
        let service = env.new_string("clipboard")?;
        let clipboard = env
            .call_method(
                activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&service)],
            )?
            .l()?;
        let text = env.new_string(path)?;
        let clip = env
            .call_static_method(
                "android/content/ClipData",
                "newPlainText",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                &[JValue::Object(&JObject::null()), JValue::Object(&text)],
            )?
            .l()?;
        env.call_method(
            clipboard,
            "setPrimaryClip",
            "(Landroid/content/ClipData;)V",
            &[JValue::Object(&clip)],
        )?;
        Ok(())
    });
    // A Java exception must not poison later JNI calls on the event thread.
    if result.is_err() && env.exception_check()? {
        env.exception_clear()?;
    }
    result
}

/// Opens the host OS file manager positioned at `path` (or its parent folder).
#[cfg(not(target_os = "android"))]
fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    let target = if path.exists() {
        path
    } else if let Some(parent) = path.parent().filter(|p| p.exists()) {
        parent
    } else {
        return Err(tr("目标路径不存在", "Target path does not exist").to_owned());
    };

    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer.exe");
        if target.is_file() {
            // Pass `/select,` and the path as separate arguments so spaces/commas are quoted by
            // Command::arg cleanly, or fall back to opening the parent directory if needed.
            cmd.arg("/select,").arg(target);
        } else {
            cmd.arg(target);
        }
        let mut child = cmd.spawn().map_err(|err| format!("{err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if target.is_file() {
            cmd.arg("-R");
        }
        cmd.arg(target);
        let mut child = cmd.spawn().map_err(|err| format!("{err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        let open_dir = if target.is_file() {
            target.parent().unwrap_or(target)
        } else {
            target
        };
        let mut child = std::process::Command::new("xdg-open")
            .arg(open_dir)
            .spawn()
            .map_err(|err| format!("{err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg_attr(test, allow(dead_code))]
fn native_open_file(
    title: &str,
    initial_dir: Option<&Path>,
    filter_label: &str,
    extensions: &[&str],
) -> NativeDialogOutcome {
    #[cfg(target_os = "windows")]
    {
        win32_dialogs::file_dialog(
            false,
            title,
            initial_dir,
            "",
            filter_label,
            extensions,
            None,
        )
    }
    #[cfg(target_os = "macos")]
    {
        let _ = filter_label;
        macos_file_dialog(false, title, initial_dir, "", extensions)
    }
    #[cfg(target_os = "android")]
    {
        let _ = (title, initial_dir, filter_label, extensions);
        NativeDialogOutcome::Unavailable
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        linux_file_dialog(false, title, initial_dir, "", filter_label, extensions)
    }
}

fn native_save_file(
    title: &str,
    initial_dir: Option<&Path>,
    default_name: &str,
    filter_label: &str,
    extensions: &[&str],
    default_ext: Option<&str>,
) -> NativeDialogOutcome {
    #[cfg(target_os = "windows")]
    {
        win32_dialogs::file_dialog(
            true,
            title,
            initial_dir,
            default_name,
            filter_label,
            extensions,
            default_ext,
        )
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (filter_label, default_ext);
        macos_file_dialog(true, title, initial_dir, default_name, extensions)
    }
    #[cfg(target_os = "android")]
    {
        let _ = (
            title,
            initial_dir,
            default_name,
            filter_label,
            extensions,
            default_ext,
        );
        NativeDialogOutcome::Unavailable
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        let _ = default_ext;
        linux_file_dialog(
            true,
            title,
            initial_dir,
            default_name,
            filter_label,
            extensions,
        )
    }
}

#[cfg(target_os = "windows")]
mod win32_dialogs {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr;

    use super::NativeDialogOutcome;

    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const MB_OK: u32 = 0x0000_0000;
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_ICONWARNING: u32 = 0x0000_0030;
    const MB_DEFBUTTON2: u32 = 0x0000_0100;
    const IDYES: i32 = 6;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // `FOLDERID_Documents`: {FDD39AD0-238F-46AF-ADB4-6C85480369C7}
    const FOLDERID_DOCUMENTS: Guid = Guid {
        data1: 0xFDD3_9AD0,
        data2: 0x238F,
        data3: 0x46AF,
        data4: [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7],
    };

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut std::ffi::c_void,
        h_instance: *mut std::ffi::c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *const std::ffi::c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut std::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
        fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
        fn CommDlgExtendedError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            dw_flags: u32,
            h_token: *mut std::ffi::c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *mut std::ffi::c_void);
    }

    pub(super) fn known_documents_dir() -> Option<PathBuf> {
        let mut raw: *mut u16 = ptr::null_mut();
        // SAFETY: `FOLDERID_DOCUMENTS` is a valid static GUID. Per Microsoft Learn docs for
        // `SHGetKnownFolderPath`, the caller must always free `raw` via `CoTaskMemFree` if
        // non-null, even when `hr < 0`.
        let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_DOCUMENTS, 0, ptr::null_mut(), &mut raw) };
        if raw.is_null() {
            return None;
        }
        if hr < 0 {
            // SAFETY: `raw` was allocated by `SHGetKnownFolderPath` and is non-null.
            unsafe { CoTaskMemFree(raw.cast()) };
            return None;
        }
        // SAFETY: Windows guarantees `raw` is NUL-terminated UTF-16 until `CoTaskMemFree`.
        let path = unsafe {
            let mut len = 0usize;
            while *raw.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(raw, len);
            let os = OsString::from_wide(slice);
            CoTaskMemFree(raw.cast());
            PathBuf::from(os)
        };
        (!path.as_os_str().is_empty()).then_some(path)
    }

    fn to_wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub(super) fn message_box_error(title: &str, message: &str) {
        let title_w = to_wide_nul(OsStr::new(title));
        let msg_w = to_wide_nul(OsStr::new(message));
        // SAFETY: Both buffers are valid NUL-terminated UTF-16 strings alive for the call duration.
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn message_box_yes_no(title: &str, message: &str) -> bool {
        let title_w = to_wide_nul(OsStr::new(title));
        let msg_w = to_wide_nul(OsStr::new(message));
        // SAFETY: Both buffers are valid NUL-terminated UTF-16 strings alive for the call duration.
        let choice = unsafe {
            MessageBoxW(
                ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        choice == IDYES
    }

    pub(super) fn file_dialog(
        save: bool,
        title: &str,
        initial_dir: Option<&Path>,
        default_name: &str,
        filter_label: &str,
        extensions: &[&str],
        default_ext: Option<&str>,
    ) -> NativeDialogOutcome {
        let mut filter_w: Vec<u16> = Vec::new();
        let pattern = if extensions.is_empty() {
            "*.*".to_owned()
        } else {
            extensions
                .iter()
                .map(|ext| format!("*.{ext}"))
                .collect::<Vec<_>>()
                .join(";")
        };
        filter_w.extend(OsStr::new(filter_label).encode_wide());
        filter_w.push(0);
        filter_w.extend(OsStr::new(&pattern).encode_wide());
        filter_w.push(0);
        filter_w.extend(OsStr::new("All Files (*.*)").encode_wide());
        filter_w.push(0);
        filter_w.extend(OsStr::new("*.*").encode_wide());
        filter_w.push(0);
        filter_w.push(0);

        let mut file_buf = vec![0u16; 32_768];
        if !default_name.is_empty() {
            let init_name: Vec<u16> = OsStr::new(default_name).encode_wide().collect();
            let copy_len = init_name.len().min(file_buf.len() - 1);
            file_buf[..copy_len].copy_from_slice(&init_name[..copy_len]);
        }

        let title_w = to_wide_nul(OsStr::new(title));
        let dir_w = initial_dir.map(|d| to_wide_nul(d.as_os_str()));
        let def_ext_w = default_ext.map(|ext| to_wide_nul(OsStr::new(ext)));

        let flags = if save {
            OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR
        } else {
            OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR
        };

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: ptr::null_mut(),
            h_instance: ptr::null_mut(),
            lpstr_filter: filter_w.as_ptr(),
            lpstr_custom_filter: ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: file_buf.as_mut_ptr(),
            n_max_file: file_buf.len() as u32,
            lpstr_file_title: ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: dir_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            lpstr_title: title_w.as_ptr(),
            flags,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: def_ext_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            l_cust_data: 0,
            lpfn_hook: ptr::null(),
            lp_template_name: ptr::null(),
            pv_reserved: ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        // SAFETY: All pointers in `ofn` reference live buffers with valid NUL terminators
        // for the full duration of the synchronous Win32 common dialog call.
        let ok = unsafe {
            if save {
                GetSaveFileNameW(&mut ofn)
            } else {
                GetOpenFileNameW(&mut ofn)
            }
        };
        if ok == 0 {
            // SAFETY: `CommDlgExtendedError` takes no arguments and returns 0 on user cancel.
            let err = unsafe { CommDlgExtendedError() };
            return if err == 0 {
                NativeDialogOutcome::Cancelled
            } else {
                log::warn!("Win32 common file dialog failed with error 0x{err:X}");
                NativeDialogOutcome::Unavailable
            };
        }
        let nul_pos = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        let os = OsString::from_wide(&file_buf[..nul_pos]);
        if os.is_empty() {
            NativeDialogOutcome::Cancelled
        } else {
            NativeDialogOutcome::Picked(PathBuf::from(os))
        }
    }
}

#[cfg(target_os = "macos")]
fn escape_applescript(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(target_os = "macos")]
fn macos_file_dialog(
    save: bool,
    title: &str,
    initial_dir: Option<&Path>,
    default_name: &str,
    extensions: &[&str],
) -> NativeDialogOutcome {
    let mut script = String::new();
    if save {
        script.push_str(&format!(
            "POSIX path of (choose file name with prompt \"{}\"",
            escape_applescript(title)
        ));
        if !default_name.is_empty() {
            script.push_str(&format!(
                " default name \"{}\"",
                escape_applescript(default_name)
            ));
        }
    } else {
        script.push_str(&format!(
            "POSIX path of (choose file with prompt \"{}\"",
            escape_applescript(title)
        ));
        // AppleScript `of type` matches single extensions; map compound `.sekai.json` to `json`.
        let simple_exts: Vec<&str> = extensions
            .iter()
            .map(|e| e.rsplit('.').next().unwrap_or(e))
            .collect();
        if !simple_exts.is_empty() {
            let list = simple_exts
                .iter()
                .map(|ext| format!("\"{}\"", escape_applescript(ext)))
                .collect::<Vec<_>>()
                .join(", ");
            script.push_str(&format!(" of type {{{list}}}"));
        }
    }
    if let Some(dir) = initial_dir {
        script.push_str(&format!(
            " default location POSIX file \"{}\"",
            escape_applescript(&dir.to_string_lossy())
        ));
    }
    script.push(')');

    let Ok(output) = std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
    else {
        return NativeDialogOutcome::Unavailable;
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // AppleScript error -128 indicates explicit user cancellation.
        return if stderr.contains("(-128)") || stderr.contains("User canceled") {
            NativeDialogOutcome::Cancelled
        } else {
            log::warn!("osascript file dialog error: {}", stderr.trim());
            NativeDialogOutcome::Unavailable
        };
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let text = raw.trim_end_matches(&['\r', '\n'][..]);
    if text.is_empty() {
        NativeDialogOutcome::Cancelled
    } else {
        NativeDialogOutcome::Picked(PathBuf::from(text))
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
fn linux_file_dialog(
    save: bool,
    title: &str,
    initial_dir: Option<&Path>,
    default_name: &str,
    filter_label: &str,
    extensions: &[&str],
) -> NativeDialogOutcome {
    let init_path = match (initial_dir, default_name.is_empty()) {
        (Some(dir), false) => Some(dir.join(default_name)),
        (Some(dir), true) => Some(dir.to_path_buf()),
        (None, false) => Some(PathBuf::from(default_name)),
        (None, true) => None,
    };

    let mut z = std::process::Command::new("zenity");
    z.args(["--file-selection", "--title", title]);
    if save {
        z.args(["--save", "--confirm-overwrite"]);
    }
    if let Some(ref p) = init_path {
        z.arg("--filename").arg(p);
    }
    if !extensions.is_empty() {
        let globs = extensions
            .iter()
            .map(|e| format!("*.{e}"))
            .collect::<Vec<_>>()
            .join(" ");
        z.arg(format!("--file-filter={filter_label} | {globs}"));
    }
    match z.output() {
        Ok(out) if out.status.success() => {
            let raw = String::from_utf8_lossy(&out.stdout);
            let text = raw.trim_end_matches(&['\r', '\n'][..]);
            return if text.is_empty() {
                NativeDialogOutcome::Cancelled
            } else {
                NativeDialogOutcome::Picked(PathBuf::from(text))
            };
        }
        // Zenity returns exit code 1 or 5 on user cancel/timeout; other non-zero codes mean error.
        Ok(out) if matches!(out.status.code(), Some(1 | 5)) => {
            return NativeDialogOutcome::Cancelled;
        }
        Ok(out) => {
            log::warn!(
                "zenity exited unexpectedly ({:?}); falling back to kdialog",
                out.status.code()
            );
        }
        Err(_) => {}
    }

    let mut k = std::process::Command::new("kdialog");
    k.args(["--title", title]);
    if save {
        k.arg("--getsavefilename");
    } else {
        k.arg("--getopenfilename");
    }
    if let Some(ref p) = init_path {
        k.arg(p);
    } else {
        k.arg(".");
    }
    if !extensions.is_empty() {
        let globs = extensions
            .iter()
            .map(|e| format!("*.{e}"))
            .collect::<Vec<_>>()
            .join(" ");
        k.arg(format!("{filter_label} ({globs})"));
    }
    match k.output() {
        Ok(out) if out.status.success() => {
            let raw = String::from_utf8_lossy(&out.stdout);
            let text = raw.trim_end_matches(&['\r', '\n'][..]);
            if text.is_empty() {
                NativeDialogOutcome::Cancelled
            } else {
                NativeDialogOutcome::Picked(PathBuf::from(text))
            }
        }
        Ok(out) if out.status.code() == Some(1) => NativeDialogOutcome::Cancelled,
        Ok(_) | Err(_) => NativeDialogOutcome::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        allocate_unique_path, default_export_dir, ensure_extension, ensure_sekai_json_extension,
        write_files_staged,
    };

    #[test]
    fn extension_helpers_enforce_sekai_json_and_avoid_duplication() {
        assert_eq!(
            ensure_sekai_json_extension(PathBuf::from("my-world")),
            PathBuf::from("my-world.sekai.json")
        );
        assert_eq!(
            ensure_sekai_json_extension(PathBuf::from("my-world.json")),
            PathBuf::from("my-world.sekai.json")
        );
        assert_eq!(
            ensure_sekai_json_extension(PathBuf::from("my-world.sekai.json")),
            PathBuf::from("my-world.sekai.json")
        );
        assert_eq!(
            ensure_extension(PathBuf::from("atlas"), Some("png")),
            PathBuf::from("atlas.png")
        );
        assert_eq!(
            ensure_extension(PathBuf::from("atlas.png"), Some("png")),
            PathBuf::from("atlas.png")
        );
    }

    #[test]
    fn default_export_dir_targets_sekai_subdirectory() {
        let dir = default_export_dir("maps");
        assert!(
            dir.ends_with(PathBuf::from("Sekai").join("maps"))
                || dir.ends_with(PathBuf::from("sekai-exports").join("maps"))
        );
    }

    #[test]
    fn allocate_unique_path_and_staged_writes_never_clobber_unintentionally() {
        let dir = std::env::temp_dir().join(format!("sekai-native-io-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let first = allocate_unique_path(&dir, "map.png").expect("allocate first");
        assert_eq!(first, dir.join("map.png"));
        write_files_staged(&[(first.clone(), b"abc"), (dir.join("meta.json"), b"{}")])
            .expect("staged write succeeds");
        assert_eq!(std::fs::read(&first).expect("read first"), b"abc");

        let second = allocate_unique_path(&dir, "map.png").expect("allocate second");
        assert_eq!(second, dir.join("map-2.png"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_files_staged_rolls_back_when_companion_is_directory() {
        let dir =
            std::env::temp_dir().join(format!("sekai-native-io-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let main_p = dir.join("demo.png");
        let mask_p = dir.join("demo-watermask.png");
        let meta_p = dir.join("demo-heightmap-meta.json");
        std::fs::write(&main_p, b"OLD").expect("seed main");
        std::fs::create_dir(&mask_p).expect("seed dir collision");
        std::fs::write(&meta_p, b"OLD").expect("seed meta");

        let res = write_files_staged(&[
            (main_p.clone(), b"NEW"),
            (mask_p.clone(), b"NEW"),
            (meta_p.clone(), b"NEW"),
        ]);
        assert!(res.is_err(), "directory target must fail bundle write");
        assert_eq!(std::fs::read(&main_p).expect("read main"), b"OLD");
        assert!(mask_p.is_dir());
        assert_eq!(std::fs::read(&meta_p).expect("read meta"), b"OLD");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn write_files_staged_rolls_back_when_companion_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir =
            std::env::temp_dir().join(format!("sekai-native-io-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let main_p = dir.join("demo.png");
        let mask_p = dir.join("demo-watermask.png");
        let meta_p = dir.join("demo-heightmap-meta.json");
        std::fs::write(&main_p, b"OLD").expect("seed main");
        std::fs::write(&mask_p, b"OLD").expect("seed mask");
        std::fs::write(&meta_p, b"OLD").expect("seed meta");

        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&mask_p)
            .expect("lock mask exclusively");

        let res = write_files_staged(&[
            (main_p.clone(), b"NEW"),
            (mask_p.clone(), b"NEW"),
            (meta_p.clone(), b"NEW"),
        ]);
        drop(lock);

        assert!(res.is_err(), "locked companion must fail bundle write");
        assert_eq!(
            std::fs::read_to_string(&main_p).expect("read main"),
            "OLD",
            "main file must be rolled back to OLD when companion fails"
        );
        assert_eq!(std::fs::read_to_string(&mask_p).expect("read mask"), "OLD");
        assert_eq!(std::fs::read_to_string(&meta_p).expect("read meta"), "OLD");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_files_staged_preserves_preexisting_temp_and_recovery_backups() {
        let dir = std::env::temp_dir().join(format!(
            "sekai-native-io-collision-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let dest = dir.join("demo.png");
        let old_tmp = dir.join(format!("demo.png.sekai-tmp-{}-1-0", std::process::id()));
        let old_bak = dir.join(format!("demo.png.sekai-bak-{}-1-0", std::process::id()));
        std::fs::write(&dest, b"OLD").expect("seed dest");
        std::fs::write(&old_tmp, b"OWNED EARLIER").expect("seed earlier tmp");
        std::fs::write(&old_bak, b"EARLIER RECOVERY").expect("seed earlier bak");

        write_files_staged(&[(dest.clone(), b"NEW")]).expect("staged write succeeds");
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"NEW");
        assert_eq!(
            std::fs::read(&old_tmp).expect("earlier tmp preserved"),
            b"OWNED EARLIER"
        );
        assert_eq!(
            std::fs::read(&old_bak).expect("earlier bak preserved"),
            b"EARLIER RECOVERY"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_saved_project_paths_filters_recipes_and_ignores_other_files() {
        let dir = std::env::temp_dir().join(format!(
            "sekai-native-io-recipe-list-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let alpha = dir.join("alpha.sekai.json");
        let beta = dir.join("beta.json");
        let image = dir.join("not-a-recipe.png");
        let sub = dir.join("nested.sekai.json");
        std::fs::write(&alpha, b"{}").expect("write alpha");
        std::fs::write(&beta, b"{}").expect("write beta");
        std::fs::write(&image, b"PNG").expect("write image");
        std::fs::create_dir_all(&sub).expect("create nested dir");

        let listed = super::list_saved_project_paths(&dir);
        assert_eq!(listed.len(), 2);
        assert!(listed.contains(&alpha));
        assert!(listed.contains(&beta));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
