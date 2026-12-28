//! 独立 STA 持有系统对话框。这里不借用视口 HWND，也不跨线程传递 COM 对象。
use super::{Decision, Input, Path, PathBuf, Picker, Recovery, Reply, Request, Result, choose};
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
                FOS_NOTESTFILECREATE, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
                FOS_STRICTFILETYPES, FileOpenDialog, FileSaveDialog, IFileDialog,
                SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                IDCANCEL, IDNO, IDRETRY, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_RETRYCANCEL,
                MB_SETFOREGROUND, MB_YESNO, MB_YESNOCANCEL, MessageBoxW,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // 只在 CoInitializeEx 成功（含 S_FALSE）后创建，始终在本线程释放。
        unsafe { CoUninitialize() }
    }
}

struct Native(IFileDialog);

fn apartment() -> Result<Apartment> {
    // 每次请求独占一条新的 STA 线程；COM 实例先于 apartment 析构。
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    Ok(Apartment)
}

pub(super) fn open(input: Input, live: &dyn Fn() -> bool) -> Result<Option<PathBuf>> {
    let _apartment = apartment()?;
    let dialog: IFileDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)? };
    unsafe {
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        )?
    };
    filter(&dialog, input.label, &input.extensions)?;
    if !live() {
        return Ok(None);
    }
    Native(dialog).pick()
}

fn filter(dialog: &IFileDialog, label: &str, extensions: &[&str]) -> Result<()> {
    let title = HSTRING::from(label);
    let spec = HSTRING::from(
        extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";"),
    );
    // 两段宽字符串的所有者在调用期间都存活。
    unsafe {
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(title.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        }])?
    };
    Ok(())
}

pub(super) fn show(request: Request, live: &dyn Fn() -> bool) -> Reply {
    let _apartment = apartment()?;
    let mut native = Native::new(&request)?;
    choose(&request, &mut native, live)
}

/// 只对不可直接编码的数值征求同意。分批列全，不因长列表遮住取消按钮。
pub(super) fn confirm_materials<'a>(
    mut changes: impl Iterator<Item = &'a str>,
    live: &dyn Fn() -> bool,
) -> Result<bool> {
    while live() {
        let mut batch = changes.by_ref().take(8).peekable();
        if batch.peek().is_none() {
            return Ok(true);
        }
        let mut text = String::from("下列数值无法直接写入目标格式。仅改导出副本，源场景不变：\n");
        for change in batch {
            text.push_str(&change.replace('\0', "�"));
            text.push('\n');
        }
        text.push_str("\n是否接受以上改写？选择否将取消整次保存。");
        let choice = unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("光纬 · 确认材质数值改写"),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        };
        match choice {
            IDYES => (),
            IDNO => return Ok(false),
            _ => return Err(std::io::Error::last_os_error().into()),
        }
    }
    Ok(false)
}

impl Native {
    fn new(request: &Request) -> Result<Self> {
        // 系统默认的覆盖提示只对当时的候选名有效，而且会嵌套显示窗口。
        // 这里取消内置覆盖提示，只在拿到最终文件名后统一询问。
        unsafe {
            let class = match request {
                Request::File { .. } => &FileSaveDialog,
                Request::Batch { .. } => &FileOpenDialog,
            };
            let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
            let mut flags =
                dialog.GetOptions()? | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
            match request {
                Request::File { types, name } => {
                    flags =
                        (flags & !FOS_OVERWRITEPROMPT) | FOS_NOTESTFILECREATE | FOS_STRICTFILETYPES;
                    let Some(&(_, extension)) = types.first() else {
                        anyhow::bail!("未指定保存格式");
                    };
                    // COM 顺序从 1 开始。显式指定首项，不能沿用上一次模型的筛选器。
                    let names: Vec<_> = types
                        .iter()
                        .map(|&(label, ext)| {
                            (HSTRING::from(label), HSTRING::from(format!("*.{ext}")))
                        })
                        .collect();
                    let filters: Vec<_> = names
                        .iter()
                        .map(|(label, spec)| COMDLG_FILTERSPEC {
                            pszName: PCWSTR(label.as_ptr()),
                            pszSpec: PCWSTR(spec.as_ptr()),
                        })
                        .collect();
                    dialog.SetFileTypes(&filters)?;
                    dialog.SetFileTypeIndex(1)?;
                    dialog.SetDefaultExtension(&HSTRING::from(extension))?;
                    dialog.SetFileName(&HSTRING::from(name.as_str()))?;
                }
                Request::Batch { .. } => {
                    flags |= FOS_PICKFOLDERS;
                    dialog.SetTitle(w!("选择批量出图文件夹"))?;
                }
            }
            dialog.SetOptions(flags)?;
            Ok(Self(dialog))
        }
    }
}

impl Picker for Native {
    fn type_index(&mut self) -> Result<usize> {
        let index = unsafe { self.0.GetFileTypeIndex()? };
        Ok(index
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("未选择保存格式"))? as usize)
    }

    fn pick(&mut self) -> Result<Option<PathBuf>> {
        // 仅把系统明确的取消映射为空；初始化、显示和提取路径的失败均向面板返回。
        unsafe {
            if let Err(err) = self.0.Show(None) {
                if err.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(err.into());
            }
            let name = self.0.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = OsString::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.as_ptr().cast()));
            Ok(Some(path.into()))
        }
    }

    fn unavailable(&mut self, error: &anyhow::Error) -> Result<Recovery> {
        // 此前的选择窗口已经退出；“重试”只回到选路径，不自动使用同名文件。
        let text = format!("{error:#}\n\n重试：重新选择文件名或目录　取消：放弃本次保存");
        let choice = unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("光纬 · 保存位置不可用"),
                MB_RETRYCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        };
        match choice {
            IDRETRY => Ok(Recovery::Reselect),
            IDCANCEL => Ok(Recovery::Cancel),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }

    fn confirm(&mut self, files: &[&Path]) -> Result<Decision> {
        let mut text = if files.len() == 1 {
            format!("目标文件已存在：\n{}", files[0].display())
        } else {
            let mut list = format!(
                "以下 {} 张成片已存在于 {}：",
                files.len(),
                files[0].parent().unwrap_or(Path::new(".")).display()
            );
            for path in files.iter().take(12) {
                list.push('\n');
                list.push_str(&path.file_name().unwrap_or_default().to_string_lossy());
            }
            if files.len() > 12 {
                list.push_str(&format!("\n… 另有 {} 张同名成片", files.len() - 12));
            }
            list
        };
        text.push_str("\n\n是：覆盖同名文件　否：重新选择　取消：放弃本次保存");
        // 前一个 Show 已经返回，确认框与选择框没有父子嵌套；回车默认重选。
        let choice = unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("光纬 · 确认覆盖"),
                MB_YESNOCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        };
        match choice {
            IDYES => Ok(Decision::Replace),
            IDNO => Ok(Decision::Reselect),
            IDCANCEL => Ok(Decision::Cancel),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }
}
