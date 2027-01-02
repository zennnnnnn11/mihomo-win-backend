//! Only execute-side Meridian MSI plans reach here. MSI rechecks every
//! privileged prerequisite independently under `LocalSystem`.
use super::{
    Engine,
    maintenance::{self, Recovery},
};
use crate::{Error, Result, native::bytes, paths, pipe};
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            StationsAndDesktops::{
                GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, UOI_FLAGS,
                UOI_IO, USEROBJECTFLAGS,
            },
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::{
            IDRETRY, MB_ICONWARNING, MB_OK, MB_RETRYCANCEL, MB_SETFOREGROUND, MessageBoxW,
            WSF_VISIBLE,
        },
    },
    core::{BOOL, PCWSTR, w},
};

#[derive(Clone, Copy)]
pub(super) struct Ui(bool);

impl Ui {
    fn mode(engine: &Engine) -> Result<Self> {
        Ok(Self(
            engine.flag(w!("MeridianFullDisplay"))? && engine.flag(w!("MeridianInteractive"))?,
        ))
    }

    fn show(self, text: PCWSTR, retry: bool) -> bool {
        if !self.0 || !matches!(interactive_desktop(), Ok(true)) {
            return false;
        }
        let buttons = if retry { MB_RETRYCANCEL } else { MB_OK };
        // SAFETY: Static terminated strings on the verified input desktop, no borrowed owner.
        let choice = unsafe {
            MessageBoxW(
                None,
                text,
                w!("Meridian 安装程序"),
                buttons | MB_SETFOREGROUND | MB_ICONWARNING,
            )
        };
        choice == IDRETRY
    }

    pub(super) fn retry(self) -> bool {
        self.show(w!("Meridian 尚未退出，可能正在保存设置或恢复系统代理。请选择“重试”继续等待，或取消本次操作。"),true)
    }
}

fn interactive_desktop() -> Result<bool> {
    pipe::current_active()?;
    // SAFETY: Borrow the calling process's window station, never close it.
    let station = unsafe { GetProcessWindowStation()? };
    let mut flags = USEROBJECTFLAGS::default();
    let len = bytes::<USEROBJECTFLAGS>()?;
    // SAFETY: Live borrowed window station and matching writable UOI_FLAGS structure.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(station.0),
            UOI_FLAGS,
            Some((&raw mut flags).cast()),
            len,
            None,
        )?;
    };
    if flags.dwFlags & WSF_VISIBLE.cast_unsigned() == 0 {
        return Ok(false);
    }
    // SAFETY: Parameterless query for this callback thread.
    let id = unsafe { GetCurrentThreadId() };
    // SAFETY: Desktop is borrowed from the current live thread.
    let desktop = unsafe { GetThreadDesktop(id)? };
    let mut input = BOOL(0);
    let len = bytes::<BOOL>()?;
    // SAFETY: UOI_IO writes one BOOL for the borrowed desktop.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some((&raw mut input).cast()),
            len,
            None,
        )?;
    };
    Ok(input.as_bool())
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Operation {
    Enroll,
    Purge,
    Maintain,
}

fn operation(bundle: i64, package: u32, keep: bool, upgrade: bool) -> Operation {
    // Bundle and MSI actions have distinct numeric values. Unsafe uninstall
    // (bundle action 3) does not set MERIDIAN_PURGE in Bundle.wxs.
    if bundle == 4 && package == 1 && !keep {
        Operation::Purge
    } else if bundle == 6 && package == 2 && !upgrade {
        Operation::Enroll
    } else {
        Operation::Maintain
    }
}

fn recovery_problem(outcome: Recovery) -> Option<PCWSTR> {
    Some(match outcome {
        Recovery::Absent | Recovery::Recovered => return None,
        Recovery::Elevated => w!(
            "需要以原用户身份恢复系统代理。请关闭安装程序，直接双击运行，不要选择“以管理员身份运行”。"
        ),
        Recovery::MissingCli => {
            w!("找不到系统代理恢复工具。请先修复 Meridian 再卸载，或选择保留用户数据。")
        }
        Recovery::Timeout => {
            w!("系统代理恢复超时，恢复程序可能仍在运行。请稍后重试，或选择保留用户数据。")
        }
        Recovery::Failed => w!(
            "系统代理恢复失败。请打开 Meridian，关闭系统代理并正常退出后重试，或选择保留用户数据。"
        ),
        Recovery::Remaining => w!(
            "系统代理恢复记录仍然存在，暂时无法清除用户数据。请关闭系统代理后重试，或选择保留用户数据。请勿手动删除恢复记录。"
        ),
        Recovery::Unsafe => {
            w!("无法安全检查系统代理恢复记录。请检查用户数据目录的链接和权限，或选择保留用户数据。")
        }
    })
}

pub(super) fn internal_error(engine: &Engine) -> Result<()> {
    let reason = w!("安装程序无法完成必要检查。请重新运行安装程序，或查看安装日志了解详情。");
    engine.log(reason)?;
    Ui::mode(engine)?.show(reason, false);
    Ok(())
}

pub(super) fn run(engine: &Engine, package: u32) -> Result<bool> {
    let ui = Ui::mode(engine)?;
    let upgrade = engine.flag(w!("Upgrading"))?;
    let op = operation(
        engine.numeric(w!("WixBundleAction"))?,
        package,
        engine.flag(w!("KeepData"))?,
        upgrade,
    );
    let block = |reason| {
        engine.log(reason)?;
        ui.show(reason, false);
        Ok(false)
    };
    if op != Operation::Maintain {
        if pipe::current_active().is_err() {
            return block(w!(
                "未找到当前用户的活动会话。请登录 Windows 桌面，或重新连接远程桌面或 Hyper-V 增强会话后重试。"
            ));
        }
        if !matches!((engine.sid(),pipe::current_user_sid()),(Ok(a),Ok(b)) if a==b) {
            return block(w!(
                "无法确认当前 Windows 用户身份。请使用原账户登录桌面，直接双击安装程序后重试。"
            ));
        }
    }
    match maintenance::drain(ui) {
        Ok(()) => {}
        Err(Error::Timeout(_)) => {
            engine.log(w!("等待 Meridian 退出超时或已取消。"))?;
            return Ok(false);
        }
        Err(Error::Denied(_)) => {
            return block(w!(
                "无法安全确认 Meridian 进程的身份。请手动退出 Meridian 并关闭其他同名程序后重试。"
            ));
        }
        Err(_) => {
            return block(w!(
                "无法确认 Meridian 已正常退出。请手动退出应用，确认系统代理已恢复后重试。"
            ));
        }
    }
    let elevated = engine.flag(w!("WixBundleElevated"))?;
    if (op == Operation::Purge || upgrade || engine.flag(w!("WixBundleInstalled"))?)
        && let Some(reason) = recovery_problem(maintenance::recover_proxy(elevated))
    {
        if op == Operation::Purge {
            return block(reason);
        }
        engine.log(reason)?;
    }
    if op == Operation::Purge && paths::inspect_purge().is_err() {
        return block(w!(
            "无法安全清除用户数据。请关闭占用文件的程序，检查目录中的链接、权限和代理恢复记录，或选择保留用户数据。"
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_execute_uninstall_can_purge() {
        for bundle in 0..=10 {
            for package in 1..=5 {
                for keep in [true, false] {
                    for upgrade in [true, false] {
                        let op = operation(bundle, package, keep, upgrade);
                        assert_eq!(
                            op == Operation::Purge,
                            (bundle, package, keep) == (4, 1, false)
                        );
                        assert_eq!(
                            op == Operation::Enroll,
                            bundle == 6 && package == 2 && !upgrade
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn only_verified_recovery_allows_purge() {
        for outcome in [
            Recovery::Absent,
            Recovery::Recovered,
            Recovery::MissingCli,
            Recovery::Elevated,
            Recovery::Timeout,
            Recovery::Failed,
            Recovery::Remaining,
            Recovery::Unsafe,
        ] {
            assert_eq!(
                recovery_problem(outcome).is_none(),
                matches!(outcome, Recovery::Absent | Recovery::Recovered)
            );
        }
    }
}
