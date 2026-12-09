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

/// Snapshot of a DOM element's focus-ownership properties used to distinguish WordCraft's own
/// `<canvas>` and `eframe`'s hidden `TextAgent` `<input>` from host-page controls in
/// `data-host="page"` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FocusElement<'a> {
    pub is_canvas: bool,
    pub is_canvas_next_sibling: bool,
    pub tag_name: &'a str,
    pub input_type: Option<&'a str>,
    pub autocapitalize: Option<&'a str>,
    pub pointer_events: Option<&'a str>,
    pub opacity: Option<&'a str>,
    pub is_content_editable: bool,
}

/// Returns `true` iff `el` is WordCraft's `<canvas>` or `eframe`'s hidden sibling `TextAgent`
/// `<input>` (created in `eframe::web::text_agent::TextAgent::attach_unfocused`).
///
/// Any host-page `<input>`, `<textarea>`, `<select>`, `[contenteditable]`, `<button>`, or
/// `<body>` returns `false`, so capture-phase `keydown` never steals shortcuts from host-page
/// controls even before `eframe::App::update` / `raw_input_hook` runs its next tick.
pub(super) fn is_wordcraft_focus_element(el: FocusElement<'_>) -> bool {
    if el.is_canvas {
        return true;
    }
    el.is_canvas_next_sibling
        && !el.is_content_editable
        && el.tag_name.eq_ignore_ascii_case("input")
        && el.input_type.is_none_or(|t| t.eq_ignore_ascii_case("text"))
        && el.autocapitalize.is_some_and(|a| a.eq_ignore_ascii_case("off"))
        && el.pointer_events.is_some_and(|p| p.trim().eq_ignore_ascii_case("none"))
        && el.opacity.is_some_and(|o| o.trim() == "0")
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
    use super::{BrowserKey, FocusElement, is_wordcraft_focus_element, should_prevent_browser_default};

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

    fn text_agent_input() -> FocusElement<'static> {
        FocusElement {
            is_canvas: false,
            is_canvas_next_sibling: true,
            tag_name: "INPUT",
            input_type: Some("text"),
            autocapitalize: Some("off"),
            pointer_events: Some("none"),
            opacity: Some("0"),
            is_content_editable: false,
        }
    }

    #[test]
    fn recognizes_canvas_and_eframe_text_agent_as_wordcraft_focus_owners() {
        assert!(is_wordcraft_focus_element(FocusElement {
            is_canvas: true,
            is_canvas_next_sibling: false,
            tag_name: "CANVAS",
            input_type: None,
            autocapitalize: None,
            pointer_events: None,
            opacity: None,
            is_content_editable: false,
        }));
        assert!(is_wordcraft_focus_element(text_agent_input()));
        assert!(is_wordcraft_focus_element(FocusElement { input_type: None, ..text_agent_input() }));
    }

    #[test]
    fn rejects_host_page_inputs_and_other_elements() {
        for el in [
            // Ordinary host-page <input> elsewhere in the document.
            FocusElement { is_canvas_next_sibling: false, pointer_events: None, opacity: None, ..text_agent_input() },
            // Visible host-page <input> placed right after <canvas>.
            FocusElement { pointer_events: None, opacity: None, autocapitalize: None, ..text_agent_input() },
            // Host-page <input> with opacity: 0 but interactive pointer-events.
            FocusElement { pointer_events: Some("auto"), ..text_agent_input() },
            // Host-page <input> with pointer-events: none but visible.
            FocusElement { opacity: Some("1"), ..text_agent_input() },
            // Host-page <input type="search"> next to canvas.
            FocusElement { input_type: Some("search"), ..text_agent_input() },
            // Hidden input not immediately adjacent to canvas.
            FocusElement { is_canvas_next_sibling: false, ..text_agent_input() },
            // Host-page <textarea>, <select>, contenteditable, <button>, <body>.
            FocusElement { tag_name: "TEXTAREA", input_type: None, ..text_agent_input() },
            FocusElement { tag_name: "SELECT", input_type: None, ..text_agent_input() },
            FocusElement { tag_name: "DIV", input_type: None, is_content_editable: true, ..text_agent_input() },
            FocusElement { is_content_editable: true, ..text_agent_input() },
            FocusElement { tag_name: "BUTTON", input_type: None, is_canvas_next_sibling: false, ..text_agent_input() },
            FocusElement { tag_name: "BODY", input_type: None, is_canvas_next_sibling: false, ..text_agent_input() },
        ] {
            assert!(!is_wordcraft_focus_element(el), "unexpected focus ownership for {el:?}");
        }
    }
}
