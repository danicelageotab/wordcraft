//! Browser shortcut interception policy for WordCraft Web.
//!
//! `eframe`'s built-in web `keydown` handler only calls `preventDefault()` on a fixed list of
//! chords (`Mod+,`, `Mod+O`, `Mod+P`, `Mod+S`, `Tab`, `Backspace`, arrows, `Space`). Without
//! preventing the browser default here, document-search chords (`Ctrl+F` / `Cmd+F`, `Ctrl+G` /
//! `Cmd+G`, `Ctrl+Shift+G` / `Cmd+Shift+G`, `F3` / `Shift+F3`, and `Ctrl+H`) still open the
//! browser's Find-in-page bar or History tab and steal focus from WordCraft's Navigation pane
//! search box and Find & Replace dialog.

/// Normalized fields of a DOM `KeyboardEvent` needed to decide whether to call
/// `event.preventDefault()` before `eframe` handles the event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BrowserKey<'a> {
    pub key: &'a str,
    pub code: &'a str,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    pub composing: bool,
}

/// Whether `wordcraft-web` should call `preventDefault()` on this `keydown` event while WordCraft
/// has focus so the browser does not open its own Find bar or History view.
///
/// Leaves browser navigation, reload, tab management, DevTools, and clipboard chords (`Mod+R`,
/// `F5`, `Mod+W`, `Mod+T`, `Mod+Shift+I/J/C`, `Mod+C/V/X/A`, `Cmd+H`, `Cmd+Shift+F`,
/// `Mod+Ctrl+F`) untouched.
pub(super) fn should_prevent_browser_default(ev: BrowserKey<'_>) -> bool {
    if ev.composing || ev.alt {
        return false;
    }
    if ev.ctrl ^ ev.meta {
        // Find (`edit.find`: Mod+F). Do not intercept Mod+Shift+F (macOS toolbar toggle) or
        // Mod+Ctrl+F (full screen).
        if !ev.shift && matches_letter(ev.key, ev.code, 'f', "KeyF") {
            return true;
        }
        // Find Next / Find Previous / Word Count (`edit.findNext`, `edit.findPrevious`,
        // `review.wordCount`: Mod+G, Mod+Shift+G). Otherwise browsers run Find Next/Previous.
        if matches_letter(ev.key, ev.code, 'g', "KeyG") {
            return true;
        }
        // Find and Replace (`edit.findReplace`: Ctrl+H). Only prevent Ctrl+H (Chrome History on
        // Windows/Linux, Word for Mac's Replace shortcut); never intercept Cmd+H (macOS Hide).
        if ev.ctrl && !ev.meta && !ev.shift && matches_letter(ev.key, ev.code, 'h', "KeyH") {
            return true;
        }
        return false;
    }
    // F3 / Shift+F3 (`edit.findNext` / `format.changeCase`). Otherwise browsers run Find Next/Prev.
    !ev.ctrl && !ev.meta && (ev.key == "F3" || ev.code == "F3")
}

/// Matches a Latin letter key by `event.key` (case-insensitive) on Latin layouts, or by physical
/// `event.code` when `event.key` is a single non-ASCII character (e.g. Cyrillic/Greek/Hebrew
/// layouts where `Ctrl+F` sends a localized letter with `code == "KeyF"`).
fn matches_letter(key: &str, code: &str, ascii_lower: char, physical_code: &str) -> bool {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii() => ch.to_ascii_lowercase() == ascii_lower,
        (Some(_), None) => code == physical_code,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserKey, should_prevent_browser_default};

    fn key<'a>(key: &'a str, code: &'a str) -> BrowserKey<'a> {
        BrowserKey { key, code, ctrl: false, meta: false, alt: false, shift: false, composing: false }
    }

    #[test]
    fn prevents_browser_find_chords_on_ctrl_and_cmd() {
        for ev in [
            BrowserKey { ctrl: true, ..key("f", "KeyF") },
            BrowserKey { ctrl: true, ..key("F", "KeyF") },
            BrowserKey { meta: true, ..key("f", "KeyF") },
            BrowserKey { meta: true, ..key("F", "KeyF") },
            // Non-Latin keyboard layout (e.g. Cyrillic 'а' on physical KeyF).
            BrowserKey { ctrl: true, ..key("а", "KeyF") },
            BrowserKey { meta: true, ..key("а", "KeyF") },
            // Dvorak layout where logical 'f' sits on physical KeyY.
            BrowserKey { ctrl: true, ..key("f", "KeyY") },
        ] {
            assert!(should_prevent_browser_default(ev), "expected preventDefault for {ev:?}");
        }
    }

    #[test]
    fn prevents_find_next_previous_and_ctrl_h_replace_chords() {
        for ev in [
            BrowserKey { ctrl: true, ..key("g", "KeyG") },
            BrowserKey { meta: true, ..key("g", "KeyG") },
            BrowserKey { ctrl: true, shift: true, ..key("G", "KeyG") },
            BrowserKey { meta: true, shift: true, ..key("G", "KeyG") },
            BrowserKey { ctrl: true, ..key("h", "KeyH") },
            BrowserKey { ctrl: true, ..key("H", "KeyH") },
            key("F3", "F3"),
            BrowserKey { shift: true, ..key("F3", "F3") },
        ] {
            assert!(should_prevent_browser_default(ev), "expected preventDefault for {ev:?}");
        }
    }

    #[test]
    fn leaves_unrelated_modified_and_browser_chords_alone() {
        for ev in [
            // Plain typing.
            key("f", "KeyF"),
            key("g", "KeyG"),
            key("h", "KeyH"),
            // Shift/Alt/both-mod Find variants and macOS Cmd+H (Hide App).
            BrowserKey { ctrl: true, shift: true, ..key("F", "KeyF") },
            BrowserKey { meta: true, shift: true, ..key("F", "KeyF") },
            BrowserKey { ctrl: true, alt: true, ..key("f", "KeyF") },
            BrowserKey { ctrl: true, meta: true, ..key("f", "KeyF") },
            BrowserKey { meta: true, ..key("h", "KeyH") },
            BrowserKey { ctrl: true, shift: true, ..key("H", "KeyH") },
            // Modified F3 (Spike / Alt+F3).
            BrowserKey { ctrl: true, ..key("F3", "F3") },
            BrowserKey { meta: true, ..key("F3", "F3") },
            BrowserKey { alt: true, ..key("F3", "F3") },
            // Dvorak Ctrl+U sits on physical KeyF; ASCII key wins over physical code.
            BrowserKey { ctrl: true, ..key("u", "KeyF") },
            // IME composition and dead keys.
            BrowserKey { ctrl: true, composing: true, ..key("f", "KeyF") },
            BrowserKey { ctrl: true, ..key("Dead", "KeyF") },
            // Standard browser & clipboard shortcuts must stay untouched.
            BrowserKey { ctrl: true, ..key("c", "KeyC") },
            BrowserKey { ctrl: true, ..key("v", "KeyV") },
            BrowserKey { ctrl: true, ..key("x", "KeyX") },
            BrowserKey { ctrl: true, ..key("a", "KeyA") },
            BrowserKey { ctrl: true, ..key("r", "KeyR") },
            BrowserKey { meta: true, ..key("r", "KeyR") },
            key("F5", "F5"),
            BrowserKey { ctrl: true, ..key("w", "KeyW") },
            BrowserKey { meta: true, ..key("w", "KeyW") },
            BrowserKey { ctrl: true, ..key("t", "KeyT") },
            BrowserKey { ctrl: true, shift: true, ..key("I", "KeyI") },
            BrowserKey { meta: true, alt: true, ..key("i", "KeyI") },
        ] {
            assert!(!should_prevent_browser_default(ev), "unexpected preventDefault for {ev:?}");
        }
    }
}
