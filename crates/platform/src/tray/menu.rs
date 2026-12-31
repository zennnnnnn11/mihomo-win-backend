use super::{Action, Summary};
use crate::{Result, native};
use mihomo_contract::config::RoutingMode;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        UI::WindowsAndMessaging::{
            AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU,
            MF_BYCOMMAND, MF_CHECKED, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow,
            SetMenuDefaultItem, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
            WM_NULL,
        },
    },
    core::PCWSTR,
};

const ITEMS: [&str; 10] = [
    "打开 Meridian",
    "",
    "系统代理",
    "TUN 虚拟网卡",
    "规则模式",
    "全局模式",
    "直连模式",
    "应用更改",
    "",
    "退出 Meridian",
];
const FIRST: u32 = 5;
const LAST: u32 = 7;

fn radio(mode: RoutingMode) -> u32 {
    match mode {
        RoutingMode::Rule => FIRST,
        RoutingMode::Global => 6,
        RoutingMode::Direct => LAST,
    }
}
fn action(id: i32, state: &Summary) -> Option<Action> {
    Some(match id {
        1 => Action::Show,
        3 => Action::Proxy(!state.proxy),
        4 => Action::Tun(!state.tun),
        5 => Action::Route(RoutingMode::Rule),
        6 => Action::Route(RoutingMode::Global),
        7 => Action::Route(RoutingMode::Direct),
        8 if state.pending => Action::Apply,
        10 => Action::Exit,
        _ => return None,
    })
}
struct Popup(HMENU);
impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: This private menu is never attached to a window or shared.
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

fn items(state: &Summary) -> impl Iterator<Item = (usize, &'static str)> {
    (1..).zip(ITEMS).filter_map(|(id, label)| {
        let label = match id {
            4 if state.applied_tun.is_some_and(|on| on != state.tun) => "TUN 虚拟网卡（已保存）",
            8 if !state.pending => return None,
            _ => label,
        };
        Some((id, label))
    })
}

pub(super) fn show(hwnd: HWND, state: &Summary, anchor: Option<POINT>) -> Result<Option<Action>> {
    // SAFETY: Creates a new menu on the window owner thread.
    let menu = Popup(unsafe { CreatePopupMenu()? });
    for (id, label) in items(state) {
        let flags = match id {
            2 | 9 => MF_SEPARATOR,
            3 if state.proxy => MF_STRING | MF_CHECKED,
            4 if state.tun => MF_STRING | MF_CHECKED,
            _ => MF_STRING,
        };
        let label = native::wide(label)?;
        // SAFETY: Owner-thread menu, unique command id, terminated label copied by User32.
        unsafe { AppendMenuW(menu.0, flags, id, PCWSTR(label.as_ptr()))? };
    }
    // SAFETY: Item 1 exists and is addressed by command id.
    unsafe { SetMenuDefaultItem(menu.0, 1, 0)? };
    // SAFETY: Contiguous mode command ids in this menu, including the selected mode.
    unsafe { CheckMenuRadioItem(menu.0, FIRST, LAST, radio(state.mode), MF_BYCOMMAND.0)? };
    let mut point = anchor.unwrap_or_default();
    if anchor.is_none() {
        // SAFETY: Output is writable for the duration of the call.
        unsafe { GetCursorPos(&raw mut point)? };
    }
    // SAFETY: hwnd is our top-level notification window on the calling thread.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY;
    // SAFETY: The owner and menu stay alive throughout the nested message loop.
    // With TPM_RETURNCMD the binding's BOOL holds the full command number.
    let result = unsafe { TrackPopupMenuEx(menu.0, flags.0, point.x, point.y, hwnd, None) };
    // SAFETY: A benign queued message to the same owner, with no pointers.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM::default(), LPARAM::default()) };
    Ok(action(result.0, state))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_changes_only_mark_tun_when_its_value_differs() {
        let mut state = Summary {
            pending: true,
            ..Default::default()
        };
        for saved in [false, true] {
            state.tun = saved;
            for live in [None, Some(saved), Some(!saved)] {
                state.applied_tun = live;
                let tun = if live == Some(!saved) {
                    "TUN 虚拟网卡（已保存）"
                } else {
                    "TUN 虚拟网卡"
                };
                assert!(items(&state).any(|item| item == (4, tun)));
                assert!(items(&state).any(|item| item == (8, "应用更改")));
            }
        }
    }

    #[test]
    fn menu_actions_are_based_on_the_displayed_snapshot() {
        let state = Summary {
            proxy: true,
            tun: false,
            ..Default::default()
        };
        assert_eq!(action(3, &state), Some(Action::Proxy(false)));
        assert_eq!(action(4, &state), Some(Action::Tun(true)));
        for mode in [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct] {
            assert_eq!(
                action(i32::try_from(radio(mode)).unwrap(), &state),
                Some(Action::Route(mode))
            );
        }
        assert_eq!(action(0, &state), None);
        assert_eq!(action(10, &state), Some(Action::Exit));
        assert_eq!(action(8, &state), None);
        let pending = Summary {
            tun: true,
            pending: true,
            ..state
        };
        assert_eq!(action(4, &pending), Some(Action::Tun(false)));
        assert_eq!(action(8, &pending), Some(Action::Apply));
    }
}
