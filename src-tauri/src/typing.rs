//! Types text into whichever window has keyboard focus (Windows, via SendInput).
//!
//! Declared here directly against user32, so no extra crate is needed.
//! Each character is sent as a Unicode key event (KEYEVENTF_UNICODE). That works with any
//! keyboard layout and does not touch the clipboard.

use std::mem::size_of;

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const VK_RETURN: u16 = 0x0D;

// Modifier keys are released before typing. Otherwise a held hotkey modifier (Ctrl, Alt, Win)
// turns the typed characters into shortcuts in the target app.
pub(crate) const MODIFIER_KEYS: [u16; 11] = [
    0x10, // VK_SHIFT
    0x11, // VK_CONTROL
    0x12, // VK_MENU (Alt)
    0x5B, // VK_LWIN
    0x5C, // VK_RWIN
    0xA0, // VK_LSHIFT
    0xA1, // VK_RSHIFT
    0xA2, // VK_LCONTROL
    0xA3, // VK_RCONTROL
    0xA4, // VK_LMENU
    0xA5, // VK_RMENU
];

// Matches the Win32 INPUT / KEYBDINPUT layout on 64-bit Windows.
#[repr(C)]
struct KeybdInput {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
struct Input {
    kind: u32,
    ki: KeybdInput,
    // The rest of the INPUT union (MOUSEINPUT is the largest member). Keeps the size at 40 bytes.
    _pad: [u8; 8],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Input>() == 40);

#[link(name = "user32")]
unsafe extern "system" {
    fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
}

fn key(vk: u16, scan: u16, flags: u32) -> Input {
    Input {
        kind: INPUT_KEYBOARD,
        ki: KeybdInput {
            w_vk: vk,
            w_scan: scan,
            dw_flags: flags,
            time: 0,
            dw_extra_info: 0,
        },
        _pad: [0; 8],
    }
}

/// Releases modifier keys, then types `text` into the focused window.
/// Newlines are sent as Enter. Returns an error if Windows did not accept every event,
/// for example when the target app runs with higher privileges than this app.
pub fn type_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }

    let mut inputs: Vec<Input> = Vec::with_capacity(MODIFIER_KEYS.len() + text.len() * 2);
    for vk in MODIFIER_KEYS {
        inputs.push(key(vk, 0, KEYEVENTF_KEYUP));
    }
    for unit in text.encode_utf16() {
        if unit == u16::from(b'\n') {
            inputs.push(key(VK_RETURN, 0, 0));
            inputs.push(key(VK_RETURN, 0, KEYEVENTF_KEYUP));
        } else {
            inputs.push(key(0, unit, KEYEVENTF_UNICODE));
            inputs.push(key(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        }
    }

    let count = inputs.len();
    // SAFETY: `inputs` is a valid slice of `count` INPUT structs with the layout asserted above.
    let sent = unsafe { SendInput(count as u32, inputs.as_ptr(), size_of::<Input>() as i32) };
    if sent as usize != count {
        return Err(format!(
            "Windows accepted {sent} of {count} key events. The focused app may be running with higher privileges."
        ));
    }
    Ok(())
}
