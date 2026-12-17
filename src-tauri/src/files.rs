use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, IPersistFile,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetKnownFolderPath, ShellExecuteW, ShellLink, FOLDERID_Desktop,
    FOLDERID_Programs, KNOWN_FOLDER_FLAG,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;

use crate::apppack::{join_dir, substitute, AppPack};
use crate::assets::PAYLOAD_ITEMS;
use crate::util::{log_line, run_hidden};

pub struct AfterEffectsInstall {
    pub label: String,
    pub version: u32,
    pub root: String,
    pub plugins_dir: String,
}

/// Finds Adobe After Effects installations by scanning the Adobe folders and
/// returning the ones that have a `Support Files\Plug-ins` directory.
pub fn detect_after_effects() -> Vec<AfterEffectsInstall> {
    let mut roots = Vec::new();
    for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432"] {
        if let Ok(base) = std::env::var(key) {
            roots.push(Path::new(&base).join("Adobe"));
        }
    }
    roots.push(Path::new("C:\\Program Files\\Adobe").to_path_buf());

    let mut seen = HashSet::new();
    let mut installs = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("Adobe After Effects ") {
                continue;
            }
            let plugins = entry.path().join("Support Files").join("Plug-ins");
            if !plugins.is_dir() {
                continue;
            }
            let plugins_dir = plugins.to_string_lossy().to_string();
            if !seen.insert(plugins_dir.to_ascii_lowercase()) {
                continue;
            }
            let version = name
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(0);
            installs.push(AfterEffectsInstall {
                label: name,
                version,
                root: entry.path().to_string_lossy().to_string(),
                plugins_dir,
            });
        }
    }
    installs.sort_by(|a, b| b.version.cmp(&a.version).then_with(|| a.label.cmp(&b.label)));
    installs
}

pub fn kill_processes(processes: &[String], retries: u32) -> bool {
    if processes.is_empty() {
        return true;
    }
    let self_pid = std::process::id();
    for attempt in 0..retries {
        let snapshot = process_snapshot();
        let mut tree: HashSet<u32> = snapshot
            .iter()
            .filter(|p| {
                processes
                    .iter()
                    .any(|name| p.name.eq_ignore_ascii_case(name))
            })
            .map(|p| p.pid)
            .collect();
        if tree.is_empty() {
            return true;
        }
        loop {
            let before = tree.len();
            for p in &snapshot {
                if tree.contains(&p.parent) {
                    tree.insert(p.pid);
                }
            }
            if tree.len() == before {
                break;
            }
        }
        // An update installer is launched by the very app it is replacing,
        // so killing the app's process tree must never take out this process.
        tree.remove(&self_pid);
        let mut pids: Vec<u32> = tree.into_iter().collect();
        pids.sort_unstable();
        for pid in pids {
            run_hidden("taskkill", &["/PID", &pid.to_string(), "/F"]).ok();
        }
        std::thread::sleep(Duration::from_millis(350));
        let still_alive = process_snapshot().iter().any(|p| {
            p.pid != self_pid
                && processes
                    .iter()
                    .any(|name| p.name.eq_ignore_ascii_case(name))
        });
        if !still_alive {
            return true;
        }
        log_line(&format!("kill attempt {attempt} left processes running"));
    }
    let snapshot = process_snapshot();
    !snapshot.iter().any(|p| {
        p.pid != self_pid
            && processes
                .iter()
                .any(|name| p.name.eq_ignore_ascii_case(name))
    })
}

struct ProcessInfo {
    pid: u32,
    parent: u32,
    name: String,
}

fn process_snapshot() -> Vec<ProcessInfo> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return out;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            out.push(ProcessInfo {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..end]),
            });
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }
    let _ = unsafe { CloseHandle(snapshot) };
    out
}

fn write_file(dest: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = Path::new(dest).parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    fs::write(dest, bytes)
        .map_err(|e| format!("could not write {dest} ({e}) - is the app still running?"))
}

/// Copies every embedded payload item to its destination. Items without a
/// `dest` land in the install directory under their `name`; items with a
/// `dest` resolve `{promptId}` / `%ENV%` templates first. Directory items
/// recreate their tree under the destination.
pub fn stage_payload(dir: &str, vars: &HashMap<String, String>) -> Result<(), String> {
    for item in PAYLOAD_ITEMS {
        if item.dest.is_empty() {
            fs::create_dir_all(dir).map_err(|e| format!("could not create {dir}: {e}"))?;
            for file in item.files {
                let dest = join_dir(dir, file.name);
                write_file(&dest, file.bytes)?;
                log_line(&format!("staged {} ({} bytes)", file.name, file.bytes.len()));
            }
            continue;
        }

        let target = substitute(item.dest, vars);
        if target.trim().is_empty() {
            return Err("a payload destination resolved to an empty path".to_string());
        }
        if target.contains('{') {
            return Err(format!(
                "a prompt needed by payload destination '{}' was not provided",
                item.dest
            ));
        }
        if item.is_dir {
            fs::create_dir_all(&target)
                .map_err(|e| format!("could not create {target}: {e}"))?;
            for file in item.files {
                let relative = file.name.replace('/', "\\");
                let dest = join_dir(&target, &relative);
                write_file(&dest, file.bytes)?;
                log_line(&format!("staged {dest} ({} bytes)", file.bytes.len()));
            }
        } else {
            for file in item.files {
                write_file(&target, file.bytes)?;
                log_line(&format!("staged {target} ({} bytes)", file.bytes.len()));
            }
        }
    }
    Ok(())
}

/// The concrete files/directories to delete on uninstall for every payload
/// item that has an explicit destination.
pub fn payload_targets(vars: &HashMap<String, String>) -> Vec<String> {
    PAYLOAD_ITEMS
        .iter()
        .filter(|item| !item.dest.is_empty())
        .map(|item| substitute(item.dest, vars))
        .filter(|target| !target.trim().is_empty() && !target.contains('{'))
        .collect()
}

pub fn stage_file(dir: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create {dir}: {e}"))?;
    let dest = join_dir(dir, name);
    fs::write(&dest, bytes).map_err(|e| format!("could not write {name}: {e}"))?;
    Ok(dest)
}

/// Copies the running installer itself into the install directory as
/// `uninstall.exe`: a durable uninstall entry point for the Add/Remove
/// Programs registration and the Start menu uninstall shortcut (the setup
/// exe's original location - Downloads, a mount, a temp dir - is not).
pub fn stage_uninstaller(dir: &str) -> Result<String, String> {
    let src = std::env::current_exe()
        .map_err(|e| format!("could not locate the running installer: {e}"))?;
    fs::create_dir_all(dir).map_err(|e| format!("could not create {dir}: {e}"))?;
    let dest = join_dir(dir, "uninstall.exe");
    fs::copy(&src, &dest).map_err(|e| format!("could not write the uninstaller copy: {e}"))?;
    log_line(&format!("staged uninstaller copy at {dest}"));
    Ok(dest)
}

pub fn start_menu_dir() -> Result<String, String> {
    let p = unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KNOWN_FOLDER_FLAG(0), None) }
        .map_err(|e| format!("no start menu folder: {e}"))?;
    Ok(unsafe { p.to_string().map_err(|_| "bad start menu path")?.to_string() })
}

pub fn desktop_dir() -> Result<String, String> {
    let p = unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None) }
        .map_err(|e| format!("no desktop folder: {e}"))?;
    Ok(unsafe { p.to_string().map_err(|_| "bad desktop path")?.to_string() })
}

pub fn create_shortcut(
    lnk_path: &str,
    target: &str,
    arguments: &str,
    work_dir: &str,
    description: &str,
    icon_path: &str,
) -> Result<(), String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("CoCreateInstance failed: {e}"))?;

    unsafe {
        link.SetPath(&windows::core::HSTRING::from(target))
            .map_err(|e| format!("SetPath failed: {e}"))?;
        if !arguments.is_empty() {
            link.SetArguments(&windows::core::HSTRING::from(arguments)).ok();
        }
        link.SetWorkingDirectory(&windows::core::HSTRING::from(work_dir)).ok();
        link.SetDescription(&windows::core::HSTRING::from(description)).ok();
        if !icon_path.is_empty() {
            link.SetIconLocation(&windows::core::HSTRING::from(icon_path), 0).ok();
        }
    }

    let persist: IPersistFile = link
        .cast()
        .map_err(|e| format!("shortcut persist failed: {e}"))?;
    unsafe {
        persist
            .Save(&windows::core::HSTRING::from(lnk_path), false)
            .map_err(|e| format!("saving shortcut failed: {e}"))?;
    }
    Ok(())
}

pub fn delete_if_exists(path: &str) {
    match fs::symlink_metadata(path) {
        Ok(md) if md.is_dir() => {
            let _ = fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = fs::remove_file(path);
        }
        Err(_) => {}
    }
}

pub fn launch_app(exe: &str, work_dir: &str, args: &[String]) -> Result<(), String> {
    let params = args.join(" ");
    let exe_h = windows::core::HSTRING::from(exe);
    let dir_h = windows::core::HSTRING::from(work_dir);
    let params_h = windows::core::HSTRING::from(params);
    let verb = windows::core::HSTRING::from("open");
    let result = unsafe { ShellExecuteW(None, &verb, &exe_h, &params_h, &dir_h, SW_SHOW) };
    if result.0 as isize <= 32 {
        return Err(format!(
            "launching {exe} failed (ShellExecuteW={:?})",
            result.0
        ));
    }
    Ok(())
}

pub fn uninstall_files(pack: &AppPack, dir: &str, targets: &[String]) {
    kill_processes(&pack.processes, 4);

    if let Some(name) = pack.start_menu_name() {
        if let Ok(programs) = start_menu_dir() {
            delete_if_exists(&join_dir(&programs, &format!("{name}.lnk")));
            delete_if_exists(&join_dir(&programs, &format!("Uninstall {name}.lnk")));
        }
        if let Ok(desktop) = desktop_dir() {
            delete_if_exists(&join_dir(&desktop, &format!("{name}.lnk")));
        }
        if let Some(parent) = Path::new(dir).parent() {
            let company = parent
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if company == pack.publisher {
                if let Ok(programs) = start_menu_dir() {
                    delete_if_exists(&join_dir(&programs, &company));
                }
            }
        }
    }

    for target in targets {
        log_line(&format!("removing {target}"));
        delete_if_exists(target);
    }

    std::thread::sleep(Duration::from_millis(250));
    delete_if_exists(dir);
}

/// The respawned temp-copy uninstaller removes itself after a successful
/// run: a running image cannot be deleted, but it CAN be renamed, so the
/// file is moved aside and a detached `cmd` sweep deletes it once this
/// process has exited. (The ARP copy inside the install dir needs none of
/// this - the directory delete takes it with everything else.)
pub fn cleanup_temp_uninstaller() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(parent) = exe.parent() else {
        return;
    };
    if parent != std::env::temp_dir().join("Deploy") {
        return;
    }
    let renamed = exe.with_file_name(format!(
        "{}.{}.old",
        exe.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "uninstall".to_string()),
        std::process::id()
    ));
    if let Err(e) = std::fs::rename(&exe, &renamed) {
        log_line(&format!("uninstaller self-rename failed: {e}"));
        return;
    }
    // The renamed image stays mapped until this process exits (the user may
    // still be looking at the final screen), so the sweep retries the delete
    // on a two-second cadence for up to two minutes. The script rides the
    // command line verbatim: normal arg quoting wraps the whole line in
    // quotes, which cmd /c then misparses and the sweep never runs.
    let target = renamed.to_string_lossy();
    let script = format!(
        "for /l %i in (1,1,60) do @(del /f /q \"{target}\" & ping -n 2 127.0.0.1 >nul)"
    );
    let _ = crate::util::spawn_hidden_raw("cmd", &script);
}
