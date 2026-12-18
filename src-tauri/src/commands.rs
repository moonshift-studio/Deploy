use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::apppack::AppPack;
use crate::assets::{APP_VERSION, IDENTITY_MSIX, ICON_PNG, PAYLOAD_FILE_COUNT, PAYLOAD_ITEMS};
use crate::engine::{self, Progress};

#[derive(Serialize, Clone)]
pub struct PromptSuggestion {
    pub label: String,
    pub value: String,
}

#[derive(Serialize, Clone)]
pub struct PromptInfo {
    pub id: String,
    pub title: String,
    pub label: String,
    pub description: String,
    pub kind: String,
    pub default: String,
    pub required: bool,
    pub value: String,
    pub suggestions: Vec<PromptSuggestion>,
}

#[derive(Serialize, Clone)]
pub struct AppInfo {
    pub mode: String,
    pub app_name: String,
    pub version: String,
    pub description: String,
    pub publisher: String,
    pub icon: Option<String>,
    pub default_dir: String,
    pub existing_dir: Option<String>,
    pub has_identity_package: bool,
    pub payload_files: usize,
    pub restart: bool,
    pub app_args: Vec<String>,
    pub prompts: Vec<PromptInfo>,
    pub needs_dir: bool,
    pub can_start_menu: bool,
    pub can_desktop: bool,
    pub can_autostart: bool,
    pub can_launch: bool,
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    let pack = AppPack::embedded();
    let mode = crate::cli::ui_mode();
    let (restart, app_args) = match mode {
        crate::cli::Mode::Update { restart, app_args, .. } => (*restart, app_args.clone()),
        _ => (false, Vec::new()),
    };
    let stored = crate::registry::get_prompt_values(&pack);
    let prompts = pack
        .prompts
        .iter()
        .map(|prompt| {
            let default = prompt.resolved_default();
            let value = stored
                .get(&prompt.id)
                .cloned()
                .unwrap_or_else(|| default.clone());
            let suggestions = if prompt.is_after_effects() {
                crate::files::detect_after_effects()
                    .into_iter()
                    .map(|install| PromptSuggestion {
                        label: install.label,
                        value: install.plugins_dir,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            PromptInfo {
                id: prompt.id.clone(),
                title: prompt.title.clone(),
                label: prompt.label.clone(),
                description: prompt.description.clone(),
                kind: prompt.kind.clone(),
                default,
                required: prompt.required,
                value,
                suggestions,
            }
        })
        .collect();
    let needs_dir = PAYLOAD_ITEMS.iter().any(|item| item.dest.is_empty());
    let can_launch = pack.launch_exe().is_some();
    let has_menu_name = pack.start_menu_name().is_some();
    let can_autostart = pack.autostart_name().is_some() && can_launch;

    AppInfo {
        mode: mode.as_str().to_string(),
        app_name: pack.app_name.clone(),
        version: APP_VERSION.to_string(),
        description: pack.description.clone(),
        publisher: pack.publisher.clone(),
        icon: ICON_PNG
            .filter(|b| !b.is_empty())
            .map(|b| format!("data:image/png;base64,{}", STANDARD.encode(b))),
        default_dir: pack.resolved_default_dir(),
        existing_dir: crate::registry::get_install_dir(&pack),
        has_identity_package: IDENTITY_MSIX.map_or(false, |b| !b.is_empty()),
        payload_files: PAYLOAD_FILE_COUNT,
        restart,
        app_args,
        prompts,
        needs_dir,
        can_start_menu: has_menu_name && can_launch,
        can_desktop: has_menu_name && can_launch,
        can_autostart,
        can_launch,
    }
}

#[tauri::command]
pub fn choose_dir(current: String) -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Choose folder")
        .set_directory(&current)
        .pick_folder()
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
pub fn choose_file(current: String, title: Option<String>) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(title) = title {
        dialog = dialog.set_title(&title);
    }
    if let Some(parent) = std::path::Path::new(&current).parent() {
        dialog = dialog.set_directory(parent);
    }
    dialog.pick_file().map(|p| p.to_string_lossy().to_string())
}

fn emit(app: &AppHandle, p: Progress) {
    let _ = app.emit("deploy://progress", p);
}

fn report_error(app: &AppHandle, e: String) {
    emit(
        app,
        Progress {
            stage: "done".into(),
            detail: e.clone(),
            percent: 100,
            done: true,
            error: Some(e),
        },
    );
}

#[tauri::command]
pub async fn begin_install(
    app: AppHandle,
    dir: String,
    start_menu: bool,
    desktop: bool,
    autostart: bool,
    launch_after: bool,
    use_identity: bool,
    prompts: HashMap<String, String>,
) -> Result<(), String> {
    let pack = AppPack::embedded();
    let opts = engine::InstallOptions {
        dir,
        start_menu,
        desktop,
        autostart,
        launch_after,
        use_identity,
        prompts,
    };
    std::thread::spawn(move || {
        let mut sink = |p: Progress| emit(&app, p);
        if let Err(e) = engine::install(&pack, &opts, &mut sink) {
            report_error(&app, e);
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn begin_update(
    app: AppHandle,
    restart: bool,
    app_args: Vec<String>,
) -> Result<(), String> {
    let pack = AppPack::embedded();
    std::thread::spawn(move || {
        let mut sink = |p: Progress| emit(&app, p);
        if let Err(e) = engine::update(&pack, None, &app_args, restart, &mut sink) {
            report_error(&app, e);
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn begin_uninstall(app: AppHandle) -> Result<(), String> {
    let pack = AppPack::embedded();
    std::thread::spawn(move || {
        let mut sink = |p: Progress| emit(&app, p);
        if let Err(e) = engine::uninstall(&pack, &mut sink) {
            report_error(&app, e);
        }
    });
    Ok(())
}
