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
// Bounded SendInput batch size (events) to avoid overflowing target message queues on large flushes.
const MAX_SEND_INPUT_BATCH: usize = 128;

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
    fn GetAsyncKeyState(v_key: i32) -> i16;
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

fn held_modifiers() -> Vec<u16> {
    MODIFIER_KEYS
        .iter()
        .copied()
        .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
        .collect()
}

/// Builds bounded SendInput batches, releasing only `held_modifiers` and never splitting
/// a character's keydown/keyup or UTF-16 surrogate pair across batches.
fn build_input_batches(text: &str, held_modifiers: &[u16], max_batch: usize) -> Vec<Vec<Input>> {
    let limit = max_batch.max(4);
    let mut batches: Vec<Vec<Input>> = Vec::new();
    let mut current: Vec<Input> = Vec::with_capacity(limit);

    for &vk in held_modifiers {
        if current.len() >= limit {
            batches.push(std::mem::take(&mut current));
        }
        current.push(key(vk, 0, KEYEVENTF_KEYUP));
    }

    let mut utf16 = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut utf16);
        let needed = units.len() * 2;
        if !current.is_empty() && current.len() + needed > limit {
            batches.push(std::mem::take(&mut current));
        }
        for &unit in units.iter() {
            if unit == u16::from(b'\n') {
                current.push(key(VK_RETURN, 0, 0));
                current.push(key(VK_RETURN, 0, KEYEVENTF_KEYUP));
            } else {
                current.push(key(0, unit, KEYEVENTF_UNICODE));
                current.push(key(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
    }

    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Releases held modifier keys, then types `text` into the focused window in bounded batches.
/// Newlines are sent as Enter. Returns an error if Windows did not accept every event,
/// for example when the target app runs with higher privileges than this app.
pub fn type_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }

    let held = held_modifiers();
    let batches = build_input_batches(text, &held, MAX_SEND_INPUT_BATCH);
    for batch in batches {
        let count = batch.len();
        // SAFETY: `batch` is a valid slice of `count` INPUT structs with the layout asserted above.
        let sent = unsafe { SendInput(count as u32, batch.as_ptr(), size_of::<Input>() as i32) };
        if sent as usize != count {
            return Err(format!(
                "Windows accepted {sent} of {count} key events. The focused app may be running with higher privileges."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_no_modifier_keyups_when_none_are_held() {
        let batches = build_input_batches("hi", &[], MAX_SEND_INPUT_BATCH);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(batches[0][0].ki.w_vk, 0);
        assert_eq!(batches[0][0].ki.dw_flags, KEYEVENTF_UNICODE);
    }

    #[test]
    fn releases_only_actually_held_modifiers() {
        let batches = build_input_batches("a", &[0x12], MAX_SEND_INPUT_BATCH);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 3);
        assert_eq!(batches[0][0].ki.w_vk, 0x12);
        assert_eq!(batches[0][0].ki.dw_flags, KEYEVENTF_KEYUP);
    }

    #[test]
    fn chunks_large_text_without_splitting_surrogate_pairs() {
        let text = "ab😀cd";
        // max_batch = 6:
        // batch 0: "ab" (4 events); "😀" (4 events) won't fit -> starts batch 1
        // batch 1: "😀c" (4 + 2 = 6 events) -> full
        // batch 2: "d" (2 events)
        let batches = build_input_batches(text, &[], 6);
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(batches[1].len(), 6);
        assert_eq!(batches[2].len(), 2);
        // Both UTF-16 surrogate units for '😀' (0xD83D, 0xDE00) stay together in batch 1.
        assert_eq!(batches[1][0].ki.w_scan, 0xD83D);
        assert_eq!(batches[1][2].ki.w_scan, 0xDE00);
        for batch in &batches {
            assert!(batch.len() <= 6);
        }
    }
}
