//! 选择配置由应用主循环单写，和窗口、egui、GPU 生命周期无关。
//! 默认模式仅在打开新文档时使用。打开后以文档的 Trees 为准；查询或投影不写配置。
use rayweft_view::hierarchy::SelectionMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const FILE: &str = "selection-ui.json";

/// 选择交互选项。模式不在其中，避免修改显示选项时覆盖文档的工作模式。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub show_path: bool,
    pub show_frame: bool,
    pub fade: bool,
    pub fade_amount: f32,
    pub outside_exit: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            show_path: true,
            show_frame: true,
            fade: true,
            fade_amount: 0.35,
            outside_exit: true,
        }
    }
}

impl Preferences {
    /// 手改或旧版本的配置先归一化：非法淡化值回退默认，越界值收进范围。
    fn sanitize(mut self) -> Self {
        let default = Self::default();
        self.fade_amount = if self.fade_amount.is_finite() {
            self.fade_amount.clamp(0.0, 1.0)
        } else {
            default.fade_amount
        };
        self
    }
}

/// 局部变更：菜单与命令共用。只改用户指定的一项，不能拿旧的整份快照反写。
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Setting {
    ShowPath(bool),
    ShowFrame(bool),
    Fade(bool),
    FadeAmount(f32),
    OutsideExit(bool),
}

// 兼容扁平配置；mode 是下个文档的初始值，不是正在编辑的文档模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Profile {
    mode: SelectionMode,
    #[serde(flatten)]
    options: Preferences,
}

/// 本机设置文件：显式目录优先，其次 APPDATA / XDG 配置目录，最后 HOME 下的隐藏目录。
fn settings_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RAYWEFT_SETTINGS_DIR") {
        return Some(PathBuf::from(dir).join(FILE));
    }
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("Rayweft").join(FILE))
}

fn read_prefs(path: &Path) -> Result<Profile, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Profile>(&bytes)
            .map(|p| Profile {
                options: p.options.sanitize(),
                ..p
            })
            .map_err(|error| format!("选择偏好无法解析，已使用默认值：{error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Profile::default()),
        Err(error) => Err(format!("选择偏好读取失败，已使用默认值：{error}")),
    }
}

fn write_prefs(path: &Path, prefs: &Profile) -> Result<(), String> {
    rayweft_output::save_settings(path, |file| {
        serde_json::to_writer_pretty(file, prefs)?;
        Ok(())
    })
    .map_err(|error| format!("选择偏好保存失败：{error:#}"))
}

pub(super) struct Settings {
    profile: Profile,
    storage: Option<PathBuf>,
    error: Option<Arc<str>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::with_storage(settings_path())
    }
}

impl Settings {
    fn with_storage(storage: Option<PathBuf>) -> Self {
        let (profile, error) = match storage.as_deref().map(read_prefs) {
            Some(Ok(prefs)) => (prefs, None),
            Some(Err(message)) => (Profile::default(), Some(message.into())),
            None => (Profile::default(), None),
        };
        Self {
            profile,
            storage,
            error,
        }
    }

    pub(super) fn default_mode(&self) -> SelectionMode {
        self.profile.mode
    }

    pub(super) fn options(&self) -> Preferences {
        self.profile.options
    }

    pub(super) fn error(&self) -> Option<&Arc<str>> {
        self.error.as_ref()
    }

    pub(super) fn remember(&mut self, mode: SelectionMode) {
        self.commit(Profile {
            mode,
            ..self.profile
        });
    }

    pub(super) fn change(&mut self, change: Setting) {
        let mut options = self.profile.options;
        match change {
            Setting::ShowPath(v) => options.show_path = v,
            Setting::ShowFrame(v) => options.show_frame = v,
            Setting::Fade(v) => options.fade = v,
            Setting::FadeAmount(v) => options.fade_amount = v,
            Setting::OutsideExit(v) => options.outside_exit = v,
        }
        self.commit(Profile {
            options: options.sanitize(),
            ..self.profile
        });
    }

    // 写盘错误不撤回已经生效的交互；保留可诊断错误，不在绘制时重试。
    fn commit(&mut self, next: Profile) {
        if self.profile == next {
            return;
        }
        self.profile = next;
        if let Some(path) = &self.storage {
            self.error = write_prefs(path, &next).err().map(Into::into);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/selection_settings.rs"]
mod tests;
