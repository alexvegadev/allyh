#![cfg_attr(test, allow(dead_code))]

use std::io::{self, Write};

/// Result of writing text to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyTarget {
    /// Written to the native OS clipboard (and OSC 52 sequence emitted for terminal/SSH support).
    SystemAndOsc52,
    /// Native OS clipboard unavailable; emitted OSC 52 escape sequence to stdout.
    Osc52Only,
}

impl CopyTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::SystemAndOsc52 => "system clipboard",
            Self::Osc52Only => "terminal clipboard (OSC 52)",
        }
    }
}

/// Write `text` to the native OS clipboard (when available) and also emit an OSC 52
/// sequence so remote/tmux/SSH terminals stay synchronized.
pub fn copy_text(text: &str) -> CopyTarget {
    let native_ok = write_native_clipboard(text).is_ok();
    write_osc52_clipboard(text);
    if native_ok {
        CopyTarget::SystemAndOsc52
    } else {
        CopyTarget::Osc52Only
    }
}

/// Read UTF-8 text from the native OS clipboard.
pub fn paste_text() -> Result<String, String> {
    read_native_clipboard()
}

/// Emit an OSC 52 escape sequence to set the terminal emulator's clipboard.
pub fn write_osc52_clipboard(text: &str) {
    let encoded = base64_encode(text.as_bytes());
    let mut out = io::stdout();
    let _ = write!(out, "\x1b]52;c;{encoded}\x07");
    let _ = out.flush();
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn write_native_clipboard(text: &str) -> Result<(), String> {
    win32::write_unicode_text(text)
}

#[cfg(target_os = "windows")]
fn read_native_clipboard() -> Result<String, String> {
    win32::read_unicode_text()
}

#[cfg(target_os = "macos")]
fn write_native_clipboard(text: &str) -> Result<(), String> {
    run_stdin_command("pbcopy", &[], text)
}

#[cfg(target_os = "macos")]
fn read_native_clipboard() -> Result<String, String> {
    run_stdout_command("pbpaste", &[])
}

#[cfg(all(unix, not(target_os = "macos")))]
fn write_native_clipboard(text: &str) -> Result<(), String> {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (cmd, args) in candidates {
        if run_stdin_command(cmd, args, text).is_ok() {
            return Ok(());
        }
    }
    Err("No clipboard utility found (tried wl-copy, xclip, xsel)".to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn read_native_clipboard() -> Result<String, String> {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline"]),
        ("xclip", &["-selection", "clipboard", "-o"]),
        ("xsel", &["--clipboard", "--output"]),
    ];
    for (cmd, args) in candidates {
        if let Ok(text) = run_stdout_command(cmd, args) {
            return Ok(text);
        }
    }
    Err("No clipboard utility found (tried wl-paste, xclip, xsel)".to_string())
}

#[cfg(not(any(target_os = "windows", unix)))]
fn write_native_clipboard(_text: &str) -> Result<(), String> {
    Err("Native clipboard not supported on this platform".to_string())
}

#[cfg(not(any(target_os = "windows", unix)))]
fn read_native_clipboard() -> Result<String, String> {
    Err("Native clipboard not supported on this platform".to_string())
}

#[cfg(unix)]
fn run_stdin_command(cmd: &str, args: &[&str], input: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .map_err(|e| format!("{cmd} stdin: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("{cmd} wait: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd} exited with {status}"))
    }
}

#[cfg(unix)]
fn run_stdout_command(cmd: &str, args: &[&str]) -> Result<String, String> {
    use std::process::{Command, Stdio};
    let output = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("{cmd} exited with {}", output.status))
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::ffi::c_void;
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(h_wnd_new_owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> *mut c_void;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, String> {
            for attempt in 0..5 {
                // SAFETY: Calling OpenClipboard(NULL) associates the clipboard with the current task.
                if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                    return Ok(Self);
                }
                if attempt < 4 {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Err("Unable to open Windows clipboard (busy in another application)".to_string())
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Only constructed after OpenClipboard succeeded.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    pub fn write_unicode_text(text: &str) -> Result<(), String> {
        let _guard = ClipboardGuard::open()?;
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = utf16
            .len()
            .checked_mul(std::mem::size_of::<u16>())
            .ok_or_else(|| "Clipboard payload too large".to_string())?;

        // SAFETY: Allocating moveable global memory as required by SetClipboardData.
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
        if hmem.is_null() {
            return Err("GlobalAlloc failed for clipboard payload".to_string());
        }

        // SAFETY: hmem is a valid non-null handle returned by GlobalAlloc.
        let dst = unsafe { GlobalLock(hmem) } as *mut u16;
        if dst.is_null() {
            unsafe {
                let _ = GlobalFree(hmem);
            }
            return Err("GlobalLock failed for clipboard payload".to_string());
        }

        // SAFETY: dst points to at least utf16.len() u16 elements.
        unsafe {
            ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            let _ = GlobalUnlock(hmem);
        }

        // SAFETY: Clipboard is open via _guard.
        unsafe {
            if EmptyClipboard() == 0 {
                let _ = GlobalFree(hmem);
                return Err("EmptyClipboard failed".to_string());
            }
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                let _ = GlobalFree(hmem);
                return Err("SetClipboardData failed".to_string());
            }
        }
        // Ownership of hmem transferred to the OS on SetClipboardData success.
        Ok(())
    }

    pub fn read_unicode_text() -> Result<String, String> {
        let _guard = ClipboardGuard::open()?;

        // SAFETY: Clipboard is open via _guard.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
            return Ok(String::new());
        }

        // SAFETY: Clipboard is open and CF_UNICODETEXT is available.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return Ok(String::new());
        }

        // SAFETY: handle is owned by the system; GlobalSize/GlobalLock/GlobalUnlock are paired.
        let max_u16 = unsafe { GlobalSize(handle) } / std::mem::size_of::<u16>();
        if max_u16 == 0 {
            return Ok(String::new());
        }

        let src = unsafe { GlobalLock(handle) } as *const u16;
        if src.is_null() {
            return Err("GlobalLock failed while reading clipboard".to_string());
        }

        // SAFETY: Bounded by GlobalSize(handle) / 2 and stopped at the first NUL unit.
        let slice = unsafe { std::slice::from_raw_parts(src, max_u16) };
        let len = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..len]);

        // SAFETY: Matching unlock for GlobalLock above. Do not free system-owned clipboard memory.
        unsafe {
            let _ = GlobalUnlock(handle);
        }
        Ok(text)
    }
}
