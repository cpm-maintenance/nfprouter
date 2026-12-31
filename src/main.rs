//! NFPRouter untuk Windows: sekali klik jalan, ikon tray,
//! dashboard dibuka di browser bawaan. Author: ADHYNFP.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

fn config_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("NFPRouter");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".config").join("nfprouter");
    }
    PathBuf::from(".nfprouter")
}

fn dashboard_url(token: &str) -> String {
    format!("http://127.0.0.1:20128/?t={}", token)
}

#[cfg(not(windows))]
fn main() {
    // Harness Linux untuk integration test core yang sama.
    let config = std::env::args().nth(1).unwrap_or_else(|| {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        dir.join("config.json").to_string_lossy().to_string()
    });
    let token = std::env::var("NFPR_TOKEN").unwrap_or_else(|_| "test-token".to_string());
    let code = nfprouter::start_server(config, token.clone());
    println!("NFPRouter start_server -> {} ({})", code, dashboard_url(&token));
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

#[cfg(windows)]
fn main() {
    windows_app::run();
}

#[cfg(windows)]
mod windows_app {
    use super::{config_dir, dashboard_url};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_TRAY: u32 = WM_APP + 1;
    const ID_OPEN: usize = 1001;
    const ID_AGENTS: usize = 1002;
    const ID_ABOUT: usize = 1003;
    const ID_QUIT: usize = 1004;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn open_dashboard(page: &str) {
        let token = TOKEN.get().cloned().unwrap_or_default();
        let mut url = dashboard_url(&token);
        if !page.is_empty() {
            url.push_str(&format!("#{}", page));
        }
        unsafe {
            let op = wide("open");
            let file = wide(&url);
            ShellExecuteW(
                std::ptr::null_mut(), op.as_ptr(), file.as_ptr(),
                std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL,
            );
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY => {
                let event = (lparam as u32) & 0xffff;
                if event == WM_LBUTTONDBLCLK || event == WM_LBUTTONUP {
                    open_dashboard("");
                } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                    let menu = CreatePopupMenu();
                    let items: [(usize, &str); 4] = [
                        (ID_OPEN, "Buka Dashboard NFPRouter"),
                        (ID_AGENTS, "Inject ke Agent"),
                        (ID_ABOUT, "About NFPRouter"),
                        (ID_QUIT, "Keluar"),
                    ];
                    for (id, label) in items {
                        let text = wide(label);
                        AppendMenuW(menu, MF_STRING, id, text.as_ptr());
                    }
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    TrackPopupMenu(
                        menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null(),
                    );
                    DestroyMenu(menu);
                }
                0
            }
            WM_COMMAND => {
                match wparam & 0xffff {
                    ID_OPEN => open_dashboard(""),
                    ID_AGENTS => open_dashboard("page-agents"),
                    ID_ABOUT => open_dashboard("page-about"),
                    ID_QUIT => {
                        nfprouter::stop_server();
                        PostQuitMessage(0);
                    }
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run() {
        let minimized = std::env::args().any(|a| a == "--minimized");
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        let config_path = dir.join("config.json").to_string_lossy().to_string();
        let token = nfprouter::gen_token();
        let _ = TOKEN.set(token.clone());

        let code = nfprouter::start_server(config_path, token);
        if code == 1 {
            // Sudah berjalan: cukup buka dashboard instance yang ada.
            // Token instance lama tidak diketahui; dashboard akan meminta
            // dibuka dari tray. Tampilkan pesan singkat.
            unsafe {
                let text = wide("NFPRouter sudah berjalan di tray (ikon oranye di dekat jam). Klik ikon tray untuk membuka dashboard.");
                let title = wide("NFPRouter");
                MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(),
                            MB_OK | MB_ICONINFORMATION);
            }
            return;
        }
        if code != 0 {
            unsafe {
                let text = wide("NFPRouter gagal memakai port 127.0.0.1:20128. Port mungkin dipakai aplikasi lain. Tutup aplikasi itu lalu jalankan NFPRouter lagi.");
                let title = wide("NFPRouter");
                MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(),
                            MB_OK | MB_ICONERROR);
            }
            return;
        }

        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let class_name = wide("NFPRouterTrayWindow");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: LoadIconW(hinstance, 1 as *const u16),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);
            let title = wide("NFPRouter");
            let hwnd = CreateWindowExW(
                0, class_name.as_ptr(), title.as_ptr(), 0,
                0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(),
                hinstance, std::ptr::null(),
            );

            // Ikon tray dari resource EXE (ikon NFP oranye).
            let mut icon = LoadIconW(hinstance, 1 as *const u16);
            if icon.is_null() {
                icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon;
            let tip = wide("NFPRouter — Layanan aktif 127.0.0.1:20128");
            let n = tip.len().min(nid.szTip.len());
            nid.szTip[..n].copy_from_slice(&tip[..n]);
            Shell_NotifyIconW(NIM_ADD, &nid);

            if !minimized {
                open_dashboard("");
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            Shell_NotifyIconW(NIM_DELETE, &nid);
            nfprouter::stop_server();
        }
    }
}
