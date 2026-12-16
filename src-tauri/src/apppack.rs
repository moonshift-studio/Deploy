use serde::{Deserialize, Serialize};

#[derive(Deserialize, Clone)]
pub struct AppPack {
    #[serde(rename = "appName")]
    pub app_name: String,
    pub description: String,
    pub publisher: String,
    #[serde(rename = "identityName", default)]
    pub identity_name: Option<String>,
    #[serde(rename = "identityPublisher", default)]
    pub identity_publisher: Option<String>,
    #[serde(rename = "defaultDir", default)]
    pub default_dir: Option<String>,
    #[serde(rename = "registryKey", default)]
    pub registry_key: Option<String>,
    #[serde(rename = "launchExe", default)]
    pub launch_exe: Option<String>,
    #[serde(rename = "startMenuName", default)]
    pub start_menu_name: Option<String>,
    #[serde(rename = "autostartName", default)]
    pub autostart_name: Option<String>,
    #[serde(default)]
    pub processes: Vec<String>,
    #[serde(default)]
    pub prompts: Vec<Prompt>,
    #[serde(rename = "registryValues", default)]
    pub registry_values: Vec<RegistryValue>,
}

/// A question the installer asks before copying files. The answer is exposed
/// to payload `dest` templates as `{id}`. `kind` is one of `folder`, `file`,
/// or `afterEffects` (folder prompt with auto-detected After Effects installs).
#[derive(Deserialize, Serialize, Clone)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_prompt_kind")]
    pub kind: String,
    #[serde(default)]
    pub default: String,
    #[serde(default = "default_true")]
    pub required: bool,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct RegistryValue {
    pub key: String,
    pub name: String,
    pub value: String,
}

fn default_prompt_kind() -> String {
    "folder".to_string()
}

fn default_true() -> bool {
    true
}

impl Prompt {
    pub fn is_after_effects(&self) -> bool {
        self.kind.eq_ignore_ascii_case("afterEffects")
    }

    pub fn resolved_default(&self) -> String {
        if self.is_after_effects() {
            if let Some(install) = crate::files::detect_after_effects().into_iter().next() {
                return install.plugins_dir;
            }
        }
        expand(&self.default)
    }
}

impl AppPack {
    pub fn embedded() -> AppPack {
        serde_json::from_str(crate::assets::APPPACK_JSON).expect("embedded app pack must be valid")
    }

    /// Registry key used for the install record. Falls back to a publisher/app
    /// path when the pack does not declare one.
    pub fn registry_key(&self) -> String {
        match self.registry_key.as_deref().filter(|s| !s.is_empty()) {
            Some(key) => key.to_string(),
            None => format!("Software\\{}\\{}", self.publisher, self.app_name),
        }
    }

    /// Add/Remove Programs key. Uses the sparse identity name when present,
    /// otherwise the app name.
    pub fn uninstall_key(&self) -> String {
        self.identity_name()
            .to_string()
    }

    pub fn identity_name(&self) -> &str {
        self.identity_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.app_name)
    }

    pub fn identity_publisher(&self) -> Option<&str> {
        self.identity_publisher.as_deref().filter(|s| !s.is_empty())
    }

    pub fn resolved_default_dir(&self) -> String {
        match self.default_dir.as_deref().filter(|s| !s.is_empty()) {
            Some(dir) => expand(dir),
            None => expand(&format!("%LOCALAPPDATA%\\Programs\\{}", self.app_name)),
        }
    }

    pub fn launch_exe(&self) -> Option<&str> {
        self.launch_exe.as_deref().filter(|s| !s.is_empty())
    }

    pub fn installed_exe(&self, dir: &str) -> Option<String> {
        self.launch_exe().map(|name| join_dir(dir, name))
    }

    pub fn start_menu_name(&self) -> Option<&str> {
        self.start_menu_name.as_deref().filter(|s| !s.is_empty())
    }

    pub fn autostart_name(&self) -> Option<&str> {
        self.autostart_name.as_deref().filter(|s| !s.is_empty())
    }
}

pub fn join_dir(dir: &str, name: &str) -> String {
    if dir.ends_with('\\') || dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

pub fn expand(template: &str) -> String {
    let mut out = template.to_string();
    for key in [
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
    ] {
        if let Ok(val) = std::env::var(key) {
            out = out.replace(&format!("%{key}%"), &val);
        }
    }
    out
}

/// Replaces `{promptId}` placeholders and `%ENV%` variables in a payload
/// destination template.
pub fn substitute(template: &str, vars: &std::collections::HashMap<String, String>) -> String {
    let mut out = template.to_string();
    for (key, value) in vars {
        if !value.trim().is_empty() {
            out = out.replace(&format!("{{{key}}}"), value);
        }
    }
    expand(&out)
}
