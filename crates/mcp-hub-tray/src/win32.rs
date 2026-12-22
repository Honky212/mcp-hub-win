use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_hub_core::{ApprovalQueueItem, ApprovalVerdict};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    IDCANCEL, IDI_APPLICATION, IDNO, IDYES, KillTimer, LoadIconW, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONWARNING, MB_OK, MB_YESNOCANCEL, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NCCREATE, WM_NCDESTROY, WM_NULL,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::model;
use crate::worker::{StatusSnapshot, TrayCommand, TrayEvent, spawn_worker};

const WM_APP_WORKER: u32 = WM_APP + 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 2;
const TIMER_REFRESH: usize = 1;
const TRAY_UID: u32 = 1;
const MENU_REVIEW: u32 = 1_001;
const MENU_REFRESH: u32 = 1_002;
const MENU_START: u32 = 1_003;
const MENU_STATUS: u32 = 1_004;
const MENU_EXIT: u32 = 1_005;

struct AppState {
    data_root: PathBuf,
    hwnd: HWND,
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    command_sender: Option<Sender<TrayCommand>>,
    event_receiver: Option<Receiver<TrayEvent>>,
    pending: Vec<ApprovalQueueItem>,
    healthy: bool,
    last_count: usize,
    reviewing: bool,
}

impl AppState {
    fn new(data_root: PathBuf) -> Self {
        Self {
            data_root,
            hwnd: null_mut(),
            icon: null_mut(),
            command_sender: None,
            event_receiver: None,
            pending: Vec::new(),
            healthy: false,
            last_count: 0,
            reviewing: false,
        }
    }

    fn send(&mut self, command: TrayCommand) {
        if let Some(sender) = self.command_sender.as_ref()
            && sender.send(command).is_err()
        {
            show_message(
                self.hwnd,
                "mcp-hub tray",
                "The background RPC worker is no longer available.",
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

pub fn run(data_root: PathBuf) -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(null());
        if instance.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let icon = LoadIconW(null_mut(), IDI_APPLICATION);
        if icon.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let class_name = wide("McpHubTrayWindow");
        let window_title = wide("mcp-hub tray");
        let window_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon,
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: icon,
        };
        if RegisterClassExW(&window_class) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }

        let mut state = Box::new(AppState::new(data_root));
        let state_pointer = (&mut *state) as *mut AppState;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            state_pointer.cast::<c_void>(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        state.hwnd = hwnd;
        state.icon = icon;

        let notify_hwnd = hwnd as isize;
        let notify = Arc::new(move || {
            PostMessageW(notify_hwnd as HWND, WM_APP_WORKER, 0, 0);
        });
        let (command_sender, event_receiver) =
            spawn_worker(state.data_root.clone(), notify).map_err(|error| error.to_string())?;
        state.command_sender = Some(command_sender);
        state.event_receiver = Some(event_receiver);

        let mut icon_data = notify_icon_data(hwnd, icon, TRAY_UID);
        if Shell_NotifyIconW(NIM_ADD, &icon_data) == 0 {
            DestroyWindow(hwnd);
            return Err("adding the system tray icon failed".into());
        }
        icon_data.uFlags = 0;
        icon_data.Anonymous.uVersion = 4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &icon_data);
        if SetTimer(hwnd, TIMER_REFRESH, 5_000, None) == 0 {
            Shell_NotifyIconW(NIM_DELETE, &icon_data);
            DestroyWindow(hwnd);
            return Err("installing the tray refresh timer failed".into());
        }
        update_tray(&state);
        state.send(TrayCommand::Refresh);

        let mut message: MSG = zeroed();
        loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result == -1 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            if result == 0 {
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state_pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if state_pointer.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &mut *state_pointer };
    match message {
        WM_APP_WORKER => {
            drain_events(state);
            0
        }
        WM_TIMER if wparam == TIMER_REFRESH => {
            state.send(TrayCommand::Refresh);
            0
        }
        WM_TRAY_CALLBACK => {
            let event = (lparam as u32) & 0xffff;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_context_menu(state);
            } else if event == WM_LBUTTONDBLCLK {
                review_pending(state);
            }
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let icon_data = notify_icon_data(hwnd, state.icon, TRAY_UID);
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &icon_data);
                KillTimer(hwnd, TIMER_REFRESH);
                PostQuitMessage(0);
            }
            0
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn drain_events(state: &mut AppState) {
    let events = state
        .event_receiver
        .as_ref()
        .map(|receiver| receiver.try_iter().collect::<Vec<_>>())
        .unwrap_or_default();
    for event in events {
        match event {
            TrayEvent::Queue(Ok(items)) => {
                let new_count = items.len();
                let previous_count = state.last_count;
                state.pending = items;
                state.healthy = true;
                state.last_count = new_count;
                update_tray(state);
                if new_count > previous_count && new_count > 0 {
                    notify_pending(state, new_count);
                }
            }
            TrayEvent::Queue(Err(_)) => {
                state.pending.clear();
                state.healthy = false;
                state.last_count = 0;
                update_tray(state);
            }
            TrayEvent::Status(Ok(snapshot)) => {
                show_message(
                    state.hwnd,
                    "mcp-hub status",
                    &status_text(&snapshot),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            TrayEvent::Status(Err(error)) => {
                show_message(
                    state.hwnd,
                    "mcp-hub status unavailable",
                    &error,
                    MB_OK | MB_ICONERROR,
                );
            }
            TrayEvent::Decision(Ok(_)) => {}
            TrayEvent::Decision(Err(error)) => {
                show_message(
                    state.hwnd,
                    "mcp-hub approval failed",
                    &error,
                    MB_OK | MB_ICONERROR,
                );
            }
            TrayEvent::DaemonStart(Ok(())) => {
                show_message(
                    state.hwnd,
                    "mcp-hub daemon",
                    "The daemon started successfully.",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            TrayEvent::DaemonStart(Err(error)) => {
                show_message(
                    state.hwnd,
                    "mcp-hub daemon failed to start",
                    &error,
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    }
}

fn status_text(snapshot: &StatusSnapshot) -> String {
    model::format_status(&snapshot.doctor, snapshot.cache_bytes)
}

fn show_context_menu(state: &mut AppState) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let pending_text = wide(&format!("Pending approvals: {}", state.pending.len()));
        AppendMenuW(
            menu,
            MF_STRING | MF_DISABLED | MF_GRAYED,
            0,
            pending_text.as_ptr(),
        );
        if state.pending.is_empty() {
            append_menu(
                menu,
                MF_STRING | MF_DISABLED | MF_GRAYED,
                MENU_REVIEW,
                "Review approvals",
            );
        } else {
            append_menu(menu, MF_STRING, MENU_REVIEW, "Review approvals");
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        append_menu(menu, MF_STRING, MENU_REFRESH, "Refresh");
        append_menu(menu, MF_STRING, MENU_START, "Start daemon / refresh");
        append_menu(menu, MF_STRING, MENU_STATUS, "Status");
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        append_menu(menu, MF_STRING, MENU_EXIT, "Exit");

        let mut point: POINT = zeroed();
        GetCursorPos(&mut point);
        SetForegroundWindow(state.hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            state.hwnd,
            null(),
        ) as u32;
        DestroyMenu(menu);
        PostMessageW(state.hwnd, WM_NULL, 0, 0);
        match selected {
            MENU_REVIEW => review_pending(state),
            MENU_REFRESH => state.send(TrayCommand::Refresh),
            MENU_START => state.send(TrayCommand::StartDaemon),
            MENU_STATUS => state.send(TrayCommand::Status),
            MENU_EXIT => {
                DestroyWindow(state.hwnd);
            }
            _ => {}
        }
    }
}

fn append_menu(
    menu: windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
    flags: u32,
    id: u32,
    text: &str,
) {
    let text = wide(text);
    unsafe {
        AppendMenuW(menu, flags, id as usize, text.as_ptr());
    }
}

fn review_pending(state: &mut AppState) {
    if state.reviewing {
        return;
    }
    if state.pending.is_empty() {
        show_message(
            state.hwnd,
            "mcp-hub approvals",
            "There are no pending approvals.",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }
    state.reviewing = true;
    let pending = state.pending.clone();
    let now_ms = current_unix_ms();
    for item in pending {
        let text = model::format_approval(&item, now_ms);
        let result = unsafe {
            let text = wide(&text);
            let caption = wide("mcp-hub tool approval");
            MessageBoxW(
                state.hwnd,
                text.as_ptr(),
                caption.as_ptr(),
                MB_YESNOCANCEL | MB_ICONWARNING,
            )
        };
        match result {
            IDYES => state.send(TrayCommand::Decide {
                request_id: item.request_id,
                verdict: ApprovalVerdict::Approve,
            }),
            IDNO => state.send(TrayCommand::Decide {
                request_id: item.request_id,
                verdict: ApprovalVerdict::Deny,
            }),
            IDCANCEL => break,
            _ => break,
        }
    }
    state.send(TrayCommand::Refresh);
    state.reviewing = false;
}

fn update_tray(state: &AppState) {
    let mut data = notify_icon_data(state.hwnd, state.icon, TRAY_UID);
    data.uFlags = NIF_TIP;
    copy_wide(
        &mut data.szTip,
        &model::tooltip(state.healthy, state.pending.len()),
    );
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn notify_pending(state: &AppState, pending_count: usize) {
    let mut data = notify_icon_data(state.hwnd, state.icon, TRAY_UID);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    copy_wide(&mut data.szInfoTitle, "mcp-hub approval pending");
    copy_wide(
        &mut data.szInfo,
        &format!(
            "{pending_count} desktop approval request(s) need review. Open the tray menu to decide."
        ),
    );
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn notify_icon_data(
    hwnd: HWND,
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    id: u32,
) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = id;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY_CALLBACK;
    data.hIcon = icon;
    data
}

fn copy_wide<const N: usize>(target: &mut [u16; N], text: &str) {
    target.fill(0);
    for (destination, source) in target[..N.saturating_sub(1)]
        .iter_mut()
        .zip(text.encode_utf16())
    {
        *destination = source;
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn show_message(hwnd: HWND, title: &str, text: &str, style: u32) {
    let title = wide(title);
    let text = wide(text);
    unsafe {
        MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), style);
    }
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}
