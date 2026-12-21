//! Lightweight DPI-scaled Win32 modal input dialog for renaming a virtual desktop.
use crate::platform::{desktop::normalize_desktop_name, wide};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

const EDIT_ID: usize = 101;
const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ES_AUTOHSCROLL_STYLE: u32 = 0x0080;
const BS_PUSHBUTTON_STYLE: u32 = 0x0000;
const BS_DEFPUSHBUTTON_STYLE: u32 = 0x0001;
const EM_SETSEL_MSG: u32 = 0x00b1;
const EM_LIMITTEXT_MSG: u32 = 0x00c5;
const DIALOG_W: i32 = 380;
const DIALOG_H: i32 = 148;

struct DialogState {
    edit: HWND,
    font: HFONT,
    bg_brush: HBRUSH,
    edit_brush: HBRUSH,
    bg_color: u32,
    edit_color: u32,
    fg_color: u32,
    result: Rc<RefCell<Option<String>>>,
    done: Rc<Cell<bool>>,
}

impl Drop for DialogState {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            if !self.bg_brush.is_null() {
                DeleteObject(self.bg_brush);
            }
            if !self.edit_brush.is_null() {
                DeleteObject(self.edit_brush);
            }
        }
    }
}

fn scale(value: i32, dpi: u32) -> i32 {
    ((value as i64 * dpi as i64 + 48) / 96) as i32
}

unsafe fn monitor_work_and_dpi() -> (RECT, u32) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of_val(&info) as u32;
    let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        }
    };
    let (mut x, mut y) = (96, 96);
    let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0 {
        96
    } else {
        x.max(96)
    };
    (work, dpi)
}

unsafe fn read_edit_text(edit: HWND) -> String {
    let len = GetWindowTextLengthW(edit);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_NCCREATE {
        let cs = &*(l as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as _);
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    match msg {
        WM_COMMAND => {
            let id = w & 0xffff;
            if id == ID_OK {
                let (edit, done, result) = {
                    let state = &*ptr;
                    (state.edit, Rc::clone(&state.done), Rc::clone(&state.result))
                };
                let raw = read_edit_text(edit);
                match normalize_desktop_name(&raw) {
                    Ok(name) => {
                        *result.borrow_mut() = Some(name);
                        done.set(true);
                        DestroyWindow(hwnd);
                    }
                    Err(err) => {
                        MessageBoxW(
                            hwnd,
                            wide(&err).as_ptr(),
                            wide(crate::i18n::text("rename-desktop")).as_ptr(),
                            MB_OK | MB_ICONWARNING,
                        );
                        SetFocus(edit);
                    }
                }
                0
            } else if id == ID_CANCEL {
                let state = &*ptr;
                *state.result.borrow_mut() = None;
                state.done.set(true);
                DestroyWindow(hwnd);
                0
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_CLOSE => {
            let state = &*ptr;
            *state.result.borrow_mut() = None;
            state.done.set(true);
            DestroyWindow(hwnd);
            0
        }
        WM_ERASEBKGND => {
            let mut r = std::mem::zeroed();
            GetClientRect(hwnd, &mut r);
            FillRect(w as HDC, &r, (*ptr).bg_brush);
            1
        }
        WM_CTLCOLORDLG => (*ptr).bg_brush as isize,
        WM_CTLCOLORSTATIC => {
            let state = &*ptr;
            let dc = w as HDC;
            SetTextColor(dc, state.fg_color);
            SetBkColor(dc, state.bg_color);
            state.bg_brush as isize
        }
        WM_CTLCOLOREDIT => {
            let state = &*ptr;
            let dc = w as HDC;
            SetTextColor(dc, state.fg_color);
            SetBkColor(dc, state.edit_color);
            state.edit_brush as isize
        }
        WM_NCDESTROY => {
            (*ptr).done.set(true);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            DefWindowProcW(hwnd, msg, w, l)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

fn apply_dark_theme(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let module = windows_sys::Win32::System::LibraryLoader::LoadLibraryW(
            wide("uxtheme.dll").as_ptr(),
        );
        if module.is_null() {
            return;
        }
        if let Some(proc) = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            module,
            c"SetWindowTheme".as_ptr().cast(),
        ) {
            let set_theme: unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32 =
                std::mem::transmute(proc);
            set_theme(hwnd, wide("DarkMode_Explorer").as_ptr(), std::ptr::null());
        }
        FreeLibrary(module);
    }
}

pub fn prompt(current: &str, dark: bool) -> Option<String> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("WVDH.RenameDialog");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);

        let (work, dpi) = monitor_work_and_dpi();
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let ex_style = WS_EX_DLGMODALFRAME | WS_EX_TOPMOST;
        let client_w = scale(DIALOG_W, dpi);
        let client_h = scale(DIALOG_H, dpi);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi);
        let win_w = rect.right - rect.left;
        let win_h = rect.bottom - rect.top;
        let x = work.left + (work.right - work.left - win_w) / 2;
        let y = work.top + (work.bottom - work.top - win_h) / 2;

        let (bg_color, edit_color, fg_color) = if dark {
            (0x00202020, 0x002d2d2d, 0x00ffffff)
        } else {
            (0x00f3f3f3, 0x00ffffff, 0x001a1a1a)
        };
        let prompt_text = crate::i18n::text("rename-desktop-prompt");
        let fallback_sample = format!("{prompt_text}{current}");
        let font = super::font(
            "Segoe UI",
            (10.0 * dpi as f64 / 72.0).round() as i32,
            &fallback_sample,
            CLEARTYPE_QUALITY,
        );
        let done = Rc::new(Cell::new(false));
        let result = Rc::new(RefCell::new(None));
        let state_ptr = Box::into_raw(Box::new(DialogState {
            edit: std::ptr::null_mut(),
            font,
            bg_brush: CreateSolidBrush(bg_color),
            edit_brush: CreateSolidBrush(edit_color),
            bg_color,
            edit_color,
            fg_color,
            result: Rc::clone(&result),
            done: Rc::clone(&done),
        }));

        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            wide(crate::i18n::text("rename-desktop")).as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            state_ptr.cast(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state_ptr));
            return None;
        }
        super::settings_process::set_caption_icons(hwnd);
        super::theme(hwnd, dark);

        let pad = scale(20, dpi);
        let inner_w = client_w - pad * 2;
        let label = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(prompt_text).as_ptr(),
            WS_CHILD | WS_VISIBLE,
            pad,
            scale(18, dpi),
            inner_w,
            scale(24, dpi),
            hwnd,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        let edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide(current).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL_STYLE,
            pad,
            scale(48, dpi),
            inner_w,
            scale(30, dpi),
            hwnd,
            EDIT_ID as HMENU,
            instance,
            std::ptr::null(),
        );
        let btn_w = scale(88, dpi);
        let btn_h = scale(30, dpi);
        let btn_y = client_h - pad - btn_h;
        let cancel_btn = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(crate::i18n::text("cancel")).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON_STYLE,
            client_w - pad - btn_w,
            btn_y,
            btn_w,
            btn_h,
            hwnd,
            ID_CANCEL as HMENU,
            instance,
            std::ptr::null(),
        );
        let ok_btn = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(crate::i18n::text("ok")).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON_STYLE,
            client_w - pad - btn_w * 2 - scale(10, dpi),
            btn_y,
            btn_w,
            btn_h,
            hwnd,
            ID_OK as HMENU,
            instance,
            std::ptr::null(),
        );

        (*state_ptr).edit = edit;
        let font_handle = (*state_ptr).font;
        for ctrl in [label, edit, ok_btn, cancel_btn] {
            if !ctrl.is_null() && !font_handle.is_null() {
                SendMessageW(ctrl, WM_SETFONT, font_handle as usize, 1);
            }
        }
        if dark {
            apply_dark_theme(ok_btn);
            apply_dark_theme(cancel_btn);
            apply_dark_theme(edit);
        }
        SendMessageW(edit, EM_LIMITTEXT_MSG, 128, 0);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL_MSG, 0, -1);

        let mut msg: MSG = std::mem::zeroed();
        while !done.get() {
            let ret = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if ret <= 0 {
                if ret == 0 {
                    PostQuitMessage(msg.wParam as i32);
                }
                break;
            }
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        result.take()
    }
}
