//! Тонкая обёртка над WinAPI: корзина, проверка прав администратора, перезапуск с UAC.
//! На не-Windows системах — заглушки, чтобы проект собирался и тестировался везде.

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        IsUserAnAdmin, SHEmptyRecycleBinW, SHQueryRecycleBinW, ShellExecuteW, SHERB_NOCONFIRMATION,
        SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn is_admin() -> bool {
        // SAFETY: функция без аргументов, ничего не разыменовывает.
        unsafe { IsUserAnAdmin() != 0 }
    }

    /// (размер в байтах, число элементов) по всем дискам.
    pub fn recycle_bin_stats() -> (u64, u64) {
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        // SAFETY: корень = NULL (все диски), info — валидная структура с корректным cbSize.
        let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
        if hr != 0 {
            return (0, 0);
        }
        // Копируем поля по значению (структура может быть packed на x86).
        let size = info.i64Size;
        let items = info.i64NumItems;
        (size.max(0) as u64, items.max(0) as u64)
    }

    /// Очищает корзину на всех дисках без диалогов и звука.
    pub fn empty_recycle_bin() -> bool {
        // SAFETY: HWND и корень = NULL, флаги — документированные константы.
        let hr = unsafe {
            SHEmptyRecycleBinW(
                std::ptr::null_mut(),
                std::ptr::null(),
                SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
            )
        };
        hr >= 0 // S_OK или S_FALSE
    }

    /// Запускает копию программы с запросом UAC. `true`, если пользователь согласился.
    pub fn relaunch_as_admin() -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let verb = wide(OsStr::new("runas"));
        let file = wide(exe.as_os_str());
        // SAFETY: строки нуль-терминированы и живут до конца вызова.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // По документации ShellExecute: значение > 32 означает успех.
        (result as isize) > 32
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn is_admin() -> bool {
        false
    }
    pub fn recycle_bin_stats() -> (u64, u64) {
        (0, 0)
    }
    pub fn empty_recycle_bin() -> bool {
        false
    }
    pub fn relaunch_as_admin() -> bool {
        false
    }
}

pub use imp::*;
