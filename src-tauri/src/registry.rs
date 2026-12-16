use std::collections::HashMap;

use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
use winreg::RegKey;

use crate::apppack::{AppPack, RegistryValue};
use crate::util::log_line;

pub fn open_key(pack: &AppPack, create: bool) -> Result<RegKey, String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = pack.registry_key();
    if create {
        hkcu.create_subkey(&key)
            .map(|(k, _)| k)
            .map_err(|e| format!("could not create registry key: {e}"))
    } else {
        hkcu.open_subkey_with_flags(&key, KEY_READ)
            .map_err(|e| format!("registry key not found: {e}"))
    }
}

pub fn get_install_dir(pack: &AppPack) -> Option<String> {
    open_key(pack, false)
        .and_then(|k| k.get_value::<String, _>("InstallDir").map_err(|_| "none".to_string()))
        .ok()
}

pub fn get_package_full_name(pack: &AppPack) -> Option<String> {
    open_key(pack, false)
        .and_then(|k| {
            k.get_value::<String, _>("IdentityPackage")
                .map_err(|_| "none".to_string())
        })
        .ok()
}

pub fn get_prompt_values(pack: &AppPack) -> HashMap<String, String> {
    open_key(pack, false)
        .ok()
        .and_then(|k| k.get_value::<String, _>("Prompts").ok())
        .and_then(|json| serde_json::from_str::<HashMap<String, String>>(&json).ok())
        .unwrap_or_default()
}

pub fn set_prompt_values(
    pack: &AppPack,
    values: &HashMap<String, String>,
) -> Result<(), String> {
    let key = open_key(pack, true)?;
    let json = serde_json::to_string(values)
        .map_err(|e| format!("could not serialize prompt values: {e}"))?;
    key.set_value("Prompts", &json)
        .map_err(|e| format!("registry write failed: {e}"))?;
    Ok(())
}

pub fn set_install_record(
    pack: &AppPack,
    dir: &str,
    version: &str,
    package_full_name: Option<&str>,
) -> Result<(), String> {
    let key = open_key(pack, true)?;
    key.set_value("InstallDir", &dir)
        .map_err(|e| format!("registry write failed: {e}"))?;
    let _ = key.set_value("Version", &version);
    match package_full_name {
        Some(name) => {
            let _ = key.set_value("IdentityPackage", &name);
        }
        None => {
            let _ = key.delete_value("IdentityPackage");
        }
    }
    log_line(&format!("registry record updated: {dir} ({version})"));
    Ok(())
}

pub fn set_autostart(pack: &AppPack, dir: &str) -> Result<(), String> {
    let Some(name) = pack.autostart_name() else {
        return Ok(());
    };
    let Some(exe) = pack.installed_exe(dir) else {
        return Ok(());
    };
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let run = hkcu
        .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Run", KEY_SET_VALUE)
        .map_err(|e| format!("Run key unavailable: {e}"))?;
    run.set_value(name, &format!("\"{exe}\""))
        .map_err(|e| format!("autostart write failed: {e}"))?;
    Ok(())
}

pub fn remove_autostart(pack: &AppPack) {
    let Some(name) = pack.autostart_name() else {
        return;
    };
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(run) =
        hkcu.open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Run", KEY_SET_VALUE)
    {
        let _ = run.delete_value(name);
    }
}

pub fn remove_app_key(pack: &AppPack) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey(&pack.registry_key());
}

/// Applies extra registry values declared by the app-pack (for example the
/// CEP `PlayerDebugMode` keys an unsigned panel needs).
pub fn set_registry_values(values: &[RegistryValue]) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for value in values {
        let (key, _) = hkcu
            .create_subkey(&value.key)
            .map_err(|e| format!("could not create {}: {e}", value.key))?;
        key.set_value(&value.name, &value.value)
            .map_err(|e| format!("could not write {}\\{}: {e}", value.key, value.name))?;
    }
    Ok(())
}

pub fn remove_registry_values(values: &[RegistryValue]) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for value in values {
        if let Ok(key) = hkcu.open_subkey_with_flags(&value.key, KEY_SET_VALUE) {
            let _ = key.delete_value(&value.name);
        }
    }
}

/// The Add/Remove Programs record (`HKCU\Software\Microsoft\Windows\
/// CurrentVersion\Uninstall\<identityName>`): makes the app appear in
/// Windows Settings -> Apps and in the legacy appwiz.cpl list, with an
/// `UninstallString` pointing at the uninstaller copy inside the install
/// directory. `size_kb` feeds the estimated-size column.
pub fn set_uninstall_record(
    pack: &AppPack,
    dir: &str,
    version: &str,
    uninstaller: &str,
    size_kb: u32,
) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let arp = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    let (key, _) = hkcu
        .create_subkey(format!("{arp}\\{}", pack.uninstall_key()))
        .map_err(|e| format!("could not create the uninstall registry key: {e}"))?;
    let icon = pack.installed_exe(dir).unwrap_or_else(|| uninstaller.to_string());
    let set = |name: &str, value: &str| {
        key.set_value(name, &value.to_string())
            .map_err(|e| format!("could not write {name}: {e}"))
    };
    set("DisplayName", &pack.app_name)?;
    set("DisplayVersion", version)?;
    set("Publisher", &pack.publisher)?;
    set("DisplayIcon", &format!("\"{icon}\""))?;
    set("InstallLocation", dir)?;
    set("UninstallString", &format!("\"{uninstaller}\" /uninstall"))?;
    set("QuietUninstallString", &format!("\"{uninstaller}\" /uninstall /S"))?;
    let _ = key.set_value("NoModify", &1u32);
    let _ = key.set_value("NoRepair", &1u32);
    let _ = key.set_value("EstimatedSize", &size_kb);
    log_line(&format!(
        "uninstall record written: {} -> {uninstaller}",
        pack.uninstall_key()
    ));
    Ok(())
}

pub fn remove_uninstall_record(pack: &AppPack) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey(format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}",
        pack.uninstall_key()
    ));
}
