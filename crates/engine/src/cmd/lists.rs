//! List definitions: Define New Multilevel List (`list.define`) and reading one back
//! (`list.get`). A definition is Word's abstract numbering: nine levels, each with its number
//! format, style, start, restart rule, linked paragraph style, alignment, indents, what follows
//! the number and the number's font.

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::StoryRef;
use wordcraft_doc::numbering::{Level, LevelSuffix, ListKind, levels_for};
use wordcraft_doc::props::{Align, NumRef, Rgb, TextColor, Underline};
use wordcraft_doc::section::NumFormat;

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// The most levels a list has (Word's nine).
pub const LEVELS: usize = 9;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("list.define", "Define New Multilevel List", "Home › Paragraph › Multilevel List", define).params(
            r#"{"levels": [{"format"?: "decimal|lowerLetter|upperLetter|lowerRoman|upperRoman|decimalZero|ordinal|bullet|none", "text"?: "%1.%2." (%n = level n's number; the bullet character for bullet), "start"?: n, "restartAfter"?: 0-8 (0 = never; omit = the level above), "style"?: paragraph style linked to the level | null, "align"?: "left|center|right", "alignedAt"?: pt, "indentAt"?: pt, "follow"?: "tab|space|nothing", "tabAt"?: pt | null, "font"?: string | null, "bold"?: bool, "italic"?: bool, "color"?: "RRGGBB" | null, "legal"?: bool, "customFormat"?: Word-2010 pattern to keep or set (e.g. "0001, 0002, 0003, ...": omitted keeps the level's unless "format" is supplied, null clears, a string sets it even alongside "format"; recognized patterns determine the label and unrecognized patterns render in the fallback format) | null}, …] (index = level, up to 9; fields left out keep the base list's), "num"?: list id to change in place (default: a new list), "apply"?: bool (default true: number the selected paragraphs), "name"?: string}"#,
        ),
        CommandSpec::new("list.get", "List Definition", "Home › Paragraph › Multilevel List", get)
            .params(r#"{"num"?: list id (default: the caret's list)} → {"num", "levels": [as list.define]}"#)
            .pure(),
        CommandSpec::new("list.multilevelPreset", "Multilevel List Library", "Home › Paragraph › Multilevel List", preset).params(
            r#"{"preset": "headings" (1 / 1.1 / 1.1.1) | "article" (Article I. / Section 1.01 / (a)) | "outlineHeadings" (I. / A. / 1.) | "chapter" (Chapter 1, lower levels unnumbered)} — a new list whose nine levels are linked to Heading 1–9: every paragraph in those styles is numbered, selected paragraphs already in a Heading style keep it, and any other selected paragraph becomes Heading 1 (the first level)"#,
        ),
    ]
}

/// A level as `list.define` takes it.
pub fn level_json(l: &Level) -> Value {
    let color = match l.chr.color {
        Some(TextColor::Rgb(c)) => json!(c.hex()),
        _ => Value::Null,
    };
    json!({
        "format": l.format.ooxml(),
        "text": l.text,
        "start": l.start,
        "restartAfter": if l.restart { l.restart_after.map(Value::from).unwrap_or(Value::Null) } else { json!(0) },
        "style": l.style,
        "align": match l.align {
            Align::Center => "center",
            Align::Right => "right",
            _ => "left",
        },
        "alignedAt": l.indent - l.hanging,
        "indentAt": l.indent,
        "follow": match l.suffix {
            LevelSuffix::Tab => "tab",
            LevelSuffix::Space => "space",
            LevelSuffix::Nothing => "nothing",
        },
        "tabAt": l.tab,
        "font": l.chr.font,
        "bold": l.chr.bold.unwrap_or(false),
        "italic": l.chr.italic.unwrap_or(false),
        "color": color,
        "legal": l.legal,
        "customFormat": l.custom_format,
    })
}

/// `base` changed by the fields `v` gives.
///
/// `customFormat` (Word 2010 pattern, see [`wordcraft_doc::numbering::custom_pad_width`]):
/// omitted keeps the level's pattern, `null` clears it, a string sets it. An explicit `format`
/// supersedes and clears the pattern — send `customFormat` alongside `format` to keep it
/// (`level_json` reports both, so a round-trip does). A string longer than
/// [`wordcraft_doc::numbering::MAX_CUSTOM_FORMAT`] is dropped whole; an unrecognized-but-valid
/// pattern is stored and renders in the level's fallback format (acceptance does not imply the
/// pattern will pad). A non-string, non-null value is a caller error, rejected by `list.define`.
pub fn level_from(mut l: Level, i: usize, v: &Value) -> Level {
    let pt = |k: &str| p::f32(v, k).map(|x| x.clamp(-1584.0, 1584.0));
    if let Some(f) = p::str(v, "format") {
        l.format = NumFormat::from_ooxml(f);
        // An explicitly requested standard format supersedes the level's custom pattern; send
        // `customFormat` alongside to keep it (level_json reports both, so a round-trip does).
        l.custom_format = None;
    }
    match v.get("customFormat") {
        // Oversized patterns are dropped whole, never truncated into a modified original —
        // the same policy the DOCX reader applies. Wrong-type values are rejected upstream by
        // `define`; this mutator stays infallible for its other uses.
        Some(Value::String(s)) if s.chars().count() <= wordcraft_doc::numbering::MAX_CUSTOM_FORMAT => {
            l.custom_format = Some(s.clone()).filter(|s: &String| !s.is_empty())
        }
        Some(Value::String(_)) => l.custom_format = None,
        Some(Value::Null) => l.custom_format = None,
        _ => {}
    }
    if let Some(t) = p::str(v, "text") {
        l.text = t.chars().take(64).collect();
    }
    if let Some(s) = p::u64(v, "start") {
        l.start = s.min(32_767) as u32;
    }
    match v.get("restartAfter") {
        Some(Value::Null) => {
            l.restart = true;
            l.restart_after = None;
        }
        Some(r) => {
            if let Some(k) = r.as_u64() {
                l.restart = k != 0;
                // Restarting after the level just above is the default.
                l.restart_after = Some(k.min(8) as u8).filter(|k| *k != 0 && *k as usize != i);
            }
        }
        None => {}
    }
    match v.get("style") {
        Some(Value::Null) => l.style = None,
        Some(Value::String(s)) => l.style = Some(s.chars().take(253).collect()).filter(|s: &String| !s.is_empty()),
        _ => {}
    }
    if let Some(a) = p::str(v, "align") {
        l.align = match a {
            "center" => Align::Center,
            "right" => Align::Right,
            _ => Align::Left,
        };
    }
    let aligned = pt("alignedAt").unwrap_or(l.indent - l.hanging);
    if let Some(ind) = pt("indentAt") {
        l.indent = ind;
    }
    l.hanging = l.indent - aligned;
    if let Some(f) = p::str(v, "follow") {
        l.suffix = match f {
            "space" => LevelSuffix::Space,
            "nothing" => LevelSuffix::Nothing,
            _ => LevelSuffix::Tab,
        };
    }
    match v.get("tabAt") {
        Some(Value::Null) => l.tab = None,
        Some(_) => l.tab = pt("tabAt").or(l.tab),
        None => {}
    }
    match v.get("font") {
        Some(Value::Null) => l.chr.font = None,
        Some(Value::String(s)) => l.chr.font = Some(s.chars().take(64).collect()).filter(|s: &String| !s.trim().is_empty()),
        _ => {}
    }
    if let Some(b) = p::bool(v, "bold") {
        l.chr.bold = Some(b);
        l.chr.bold_cs = Some(b);
    }
    if let Some(b) = p::bool(v, "italic") {
        l.chr.italic = Some(b);
        l.chr.italic_cs = Some(b);
    }
    if let Some(sz) = v.get("size").and_then(Value::as_f64).filter(|pt| (1.0..=1638.0).contains(pt)) {
        let sz = sz as f32;
        l.chr.size = Some(sz);
        l.chr.size_cs = Some(sz);
    }
    if let Some(u) = v.get("underline") {
        if let Some(b) = u.as_bool() {
            l.chr.underline = Some(if b { Underline::Single } else { Underline::None });
        } else if let Some(s) = u.as_str() {
            l.chr.underline = Some(Underline::from_ooxml(s));
        }
    }
    if let Some(b) = p::bool(v, "strike") {
        l.chr.strike = Some(b);
    }
    match v.get("color") {
        Some(Value::Null) => l.chr.color = None,
        Some(Value::String(s)) => l.chr.color = Rgb::parse(s).map(TextColor::Rgb).or(l.chr.color),
        _ => {}
    }
    if let Some(b) = p::bool(v, "legal") {
        l.legal = b;
    }
    l
}

/// The caret's list, if it is in one.
pub fn caret_list(s: &Session) -> Option<u32> {
    let para = s.doc.para_at(&s.sel.focus)?;
    para.props.numbering.or_else(|| s.doc.styles.resolve_para(&para.props).numbering).filter(|n| n.num != 0).map(|n| n.num)
}

/// The nine levels list `num` shows (its own level definitions over its abstract list's).
pub fn levels_of(s: &Session, num: u32) -> Option<Vec<Level>> {
    s.doc.numbering.num(num)?;
    Some((0..LEVELS).map(|i| s.doc.numbering.level(num, i as u8).cloned().unwrap_or_else(|| default_level(i))).collect())
}

/// Level `i` of a new multilevel list: 1. a. i.
fn default_level(i: usize) -> Level {
    levels_for(ListKind::Numbered).into_iter().nth(i).unwrap_or_default()
}

/// Define New Bullet (#2786): the selected paragraphs go into a list of their own whose bullet is
/// `char`, drawn in `font` (with `size`, `bold`, `italic` and `color` when given) and aligned by
/// `align` at every level they use. A list of its own, so
/// no other list using the same character changes, and it never toggles a bullet off the way
/// `para.bullets` does. Each paragraph keeps its level (level 1 when it wasn't in a list).
pub fn define_bullet(s: &mut Session, v: &Value) -> CmdResult {
    let ch = match v.get("char") {
        None => '★',
        Some(c) => {
            let c = c.as_str().ok_or_else(|| CmdError::Params("char must be one character".into()))?;
            let mut it = c.chars();
            match (it.next(), it.next()) {
                (Some(c), None) if !c.is_control() => c,
                _ => return Err(CmdError::Params("char must be one character".into())),
            }
        }
    };
    let font = match v.get("font") {
        None => None,
        Some(f) => {
            let f = f.as_str().map(str::trim).ok_or_else(|| CmdError::Params("font must be a family name".into()))?;
            if f.len() > 128 {
                return Err(CmdError::Params("font name too long".into()));
            }
            (!f.is_empty()).then(|| f.to_string())
        }
    };
    let size = match v.get("size") {
        None => None,
        Some(n) => match n.as_f64() {
            Some(pt) if (1.0..=1638.0).contains(&pt) => Some(pt as f32),
            _ => return Err(CmdError::Params("size must be 1 to 1638 points".into())),
        },
    };
    let flag = |k: &str| -> Result<Option<bool>, CmdError> {
        match v.get(k) {
            None => Ok(None),
            Some(b) => b.as_bool().map(Some).ok_or_else(|| CmdError::Params(format!("{k} must be true or false"))),
        }
    };
    let (bold, italic) = (flag("bold")?, flag("italic")?);
    let color = match v.get("color") {
        None => None,
        Some(c) => {
            let c = c.as_str().ok_or_else(|| CmdError::Params("color must be RRGGBB or auto".into()))?;
            Some(TextColor::parse(c).ok_or_else(|| CmdError::Params("color must be RRGGBB or auto".into()))?)
        }
    };
    let align = match p::str(v, "align") {
        None if v.get("align").is_none() => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        _ => return Err(CmdError::Params("align must be left, center or right".into())),
    };
    // A paragraph's level, from its own numbering or its style's (List Bullet 2 numbers its
    // paragraphs at level 2 without any of their own).
    let styles = s.doc.styles.clone();
    let level_of = |pp: &wordcraft_doc::props::ParaProps| styles.resolve_para(pp).numbering.filter(|n| n.num != 0).map_or(0, |n| n.level);
    let story = s.sel.focus.story;
    let used: std::collections::BTreeSet<u8> =
        super::selected_paths(s).iter().filter_map(|p| s.doc.para(story, p)).map(|x| level_of(&x.props)).collect();
    let mut levels = levels_for(ListKind::BulletChar(ch));
    for l in used {
        if let Some(lv) = levels.get_mut(usize::from(l)) {
            lv.text = ch.to_string();
            lv.chr.font = font.clone();
            if size.is_some() {
                lv.chr.size = size;
            }
            if bold.is_some() {
                lv.chr.bold = bold;
            }
            if italic.is_some() {
                lv.chr.italic = italic;
            }
            if color.is_some() {
                lv.chr.color = color;
            }
            if let Some(a) = align {
                lv.align = a;
            }
        }
    }
    let num = Arc::make_mut(&mut s.doc.numbering).try_add_levels(None, levels)?;
    super::para::fmt(s, &|pp| {
        let level = level_of(pp);
        pp.numbering = Some(NumRef { num, level });
        pp.indent_left = None;
        pp.indent_first = None;
        pp.indent_left_chars = None;
        pp.indent_first_chars = None;
        if pp.style.is_none() || pp.style.as_deref() == Some("Normal") {
            pp.style = Some("ListParagraph".into());
        }
    })
}

/// Define New Number Format (`para.defineNumber`): configure the number style, optional Word 2010
/// custom number pattern (`customFormat`), template text, start value, font formatting (`font`,
/// `size`, `bold`, `italic`, `underline`, `strike`, `color`), and alignment. Pass `null` for a
/// font property or `customFormat` to reset it; like [`level_from`], an explicit `format` clears
/// `custom_format` unless `customFormat` is also supplied (preserving an existing custom pattern
/// on font/alignment-only edits). When every selected paragraph is already in the same list,
/// updates that list's active/focus level in place so the list stays contiguous without altering
/// other levels; otherwise creates a new numbered list for the selection (preserving each
/// paragraph's level).
pub fn define_number(s: &mut Session, v: &Value) -> CmdResult {
    let format = match v.get("format") {
        None => None,
        Some(f) => {
            let f = f.as_str().ok_or_else(|| CmdError::Params("format must be a string".into()))?;
            Some(NumFormat::from_ooxml(f))
        }
    };
    let custom_format = match v.get("customFormat") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(cf)) => {
            if cf.chars().count() <= wordcraft_doc::numbering::MAX_CUSTOM_FORMAT {
                Some(Some(cf.clone()).filter(|s| !s.is_empty()))
            } else {
                Some(None)
            }
        }
        Some(_) => return Err(CmdError::Params("customFormat must be a string or null".into())),
    };
    let text = match v.get("text") {
        None => None,
        Some(t) => {
            let t = t.as_str().ok_or_else(|| CmdError::Params("text must be a string".into()))?;
            Some(t.chars().take(64).collect::<String>())
        }
    };
    let start = match v.get("start") {
        None => None,
        Some(n) => match n.as_u64() {
            Some(k) if k <= 100_000 => Some(k as u32),
            _ => return Err(CmdError::Params("start must be 0 to 100000".into())),
        },
    };
    let font = match v.get("font") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(f) => {
            let f = f.as_str().map(str::trim).ok_or_else(|| CmdError::Params("font must be a family name".into()))?;
            if f.len() > 128 {
                return Err(CmdError::Params("font name too long".into()));
            }
            Some((!f.is_empty()).then(|| f.to_string()))
        }
    };
    let size = match v.get("size") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(n) => match n.as_f64() {
            Some(pt) if (1.0..=1638.0).contains(&pt) => Some(Some(pt as f32)),
            _ => return Err(CmdError::Params("size must be 1 to 1638 points".into())),
        },
    };
    let flag = |k: &str| -> Result<Option<Option<bool>>, CmdError> {
        match v.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(b) => b.as_bool().map(|x| Some(Some(x))).ok_or_else(|| CmdError::Params(format!("{k} must be true, false or null"))),
        }
    };
    let (bold, italic, strike) = (flag("bold")?, flag("italic")?, flag("strike")?);
    let underline = match v.get("underline") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Bool(b)) => Some(Some(if *b { Underline::Single } else { Underline::None })),
        Some(Value::String(u)) => Some(Some(Underline::from_ooxml(u))),
        Some(_) => return Err(CmdError::Params("underline must be a boolean, style name or null".into())),
    };
    let color = match v.get("color") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(c) => {
            let c = c.as_str().ok_or_else(|| CmdError::Params("color must be RRGGBB, auto or null".into()))?;
            Some(Some(TextColor::parse(c).ok_or_else(|| CmdError::Params("color must be RRGGBB, auto or null".into()))?))
        }
    };
    let align = match p::str(v, "align") {
        None if v.get("align").is_none() => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        _ => return Err(CmdError::Params("align must be left, center or right".into())),
    };
    let apply_level = |lv: &mut Level, set_start: bool| {
        if let Some(fmt) = format {
            lv.format = fmt;
            // Align with `level_from`: an explicitly requested standard format supersedes
            // the level's custom pattern unless `customFormat` is also supplied.
            lv.custom_format = None;
        }
        if let Some(cf) = &custom_format {
            lv.custom_format = cf.clone();
        }
        if let Some(t) = &text {
            lv.text = t.clone();
        }
        if set_start {
            lv.start = start.unwrap_or(1);
        } else if let Some(st) = start {
            lv.start = st;
        }
        if let Some(f) = &font {
            lv.chr.font = f.clone();
            lv.chr.font_cs = f.clone();
        }
        if let Some(sz) = size {
            lv.chr.size = sz;
            lv.chr.size_cs = sz;
        }
        if let Some(b) = bold {
            lv.chr.bold = b;
            lv.chr.bold_cs = b;
        }
        if let Some(i) = italic {
            lv.chr.italic = i;
            lv.chr.italic_cs = i;
        }
        if let Some(u) = underline {
            lv.chr.underline = u;
        }
        if let Some(st) = strike {
            lv.chr.strike = st;
        }
        if let Some(c) = color {
            lv.chr.color = c;
        }
        if let Some(a) = align {
            lv.align = a;
        }
    };
    let styles = s.doc.styles.clone();
    let story = s.sel.focus.story;
    let paths = super::selected_paths(s);
    let refs: Vec<Option<NumRef>> =
        paths.iter().filter_map(|p| s.doc.para(story, p)).map(|x| styles.resolve_para(&x.props).numbering.filter(|n| n.num != 0)).collect();
    let shared_num = refs
        .first()
        .and_then(|r| *r)
        .map(|n| n.num)
        .filter(|&num| refs.iter().all(|r| r.is_some_and(|x| x.num == num)) && s.doc.numbering.num(num).is_some());
    let used: std::collections::BTreeSet<u8> = refs.iter().map(|r| r.map_or(0, |n| n.level)).collect();
    let focus_ref = s
        .list_label_selection()
        .map(|ll| NumRef { num: ll.num, level: ll.level })
        .or_else(|| s.doc.para_at(&s.sel.focus).and_then(|p| styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0));
    if let Some(num) = shared_num {
        let target_level = focus_ref.filter(|n| n.num == num).map(|n| n.level).or_else(|| used.iter().next().copied()).unwrap_or(0);
        mutate_level(s, num, target_level, &|lv| apply_level(lv, false))?;
        if let Some(st) = start
            && let Some(n) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|n| n.id == num)
            && let Some((_, cur)) = n.start_overrides.iter_mut().find(|(lvl, _)| *lvl == target_level)
        {
            *cur = st;
        }
        return sel_result(s);
    }
    let mut levels = levels_for(ListKind::Numbered);
    let target_level = focus_ref.map(|n| n.level).filter(|l| used.contains(l)).or_else(|| used.iter().next().copied()).unwrap_or(0);
    if let Some(lv) = levels.get_mut(usize::from(target_level)) {
        apply_level(lv, true);
    }
    let num = Arc::make_mut(&mut s.doc.numbering).try_add_levels(None, levels)?;
    let level_of = |pp: &wordcraft_doc::props::ParaProps| styles.resolve_para(pp).numbering.filter(|n| n.num != 0).map_or(0, |n| n.level);
    super::para::fmt(s, &|pp| {
        let level = level_of(pp);
        pp.numbering = Some(NumRef { num, level });
        pp.indent_left = None;
        pp.indent_first = None;
        pp.indent_left_chars = None;
        pp.indent_first_chars = None;
        if pp.style.is_none() || pp.style.as_deref() == Some("Normal") {
            pp.style = Some("ListParagraph".into());
        }
    })
}

/// Select a list's numbering at one level (`select.listLabel`), as clicking a list number or
/// bullet does in Word: Font formatting commands then style that level's numbering without
/// altering the item text. Pass `{"clear": true}` to drop the selection.
pub fn select_list_label(s: &mut Session, v: &Value) -> CmdResult {
    if p::bool(v, "clear") == Some(true) {
        s.list_label = None;
        return Ok(json!({"selected": Value::Null}));
    }
    let at = v.get("pos").and_then(super::parse_pos).map(|pos| s.doc.clamp(&pos)).unwrap_or_else(|| s.sel.focus.clone());
    let para_nr = s.doc.para_at(&at).and_then(|p| s.doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0);
    let num = p::u64(v, "num")
        .map(|n| n.min(u32::MAX as u64) as u32)
        .or_else(|| para_nr.map(|n| n.num))
        .ok_or_else(|| CmdError::Failed("not in a list".into()))?;
    let level = p::u64(v, "level").map(|l| l.min(u8::MAX as u64) as u8).or_else(|| para_nr.map(|n| n.level)).unwrap_or(0);
    if s.doc.numbering.level(num, level).is_none() {
        return Err(CmdError::Params("no such list level".into()));
    }
    if para_nr != Some(NumRef { num, level }) {
        return Err(CmdError::Failed("paragraph is not at that list level".into()));
    }
    s.sel = crate::Selection::caret(at.clone());
    s.column = None;
    s.list_label = Some(crate::ListLabelSelection { sel: s.sel.clone(), num, level });
    Ok(json!({
        "selected": {"story": at.story, "num": num, "level": level},
        "pos": super::pos_json(&at),
    }))
}

/// Mutate one level of list `num` cleanly: edits `num`'s level override if one exists, edits
/// the abstract level directly when `num` is the sole user of its abstract definition, or
/// introduces a per-list level override when the abstract definition is shared with other lists.
pub(crate) fn mutate_level(s: &mut Session, num: u32, level: u8, f: &dyn Fn(&mut Level)) -> Result<(), CmdError> {
    let aid = s.doc.numbering.num(num).map(|n| n.abstract_id).ok_or_else(|| CmdError::Failed("no such list".into()))?;
    let has_override = s.doc.numbering.num(num).is_some_and(|n| n.level_overrides.iter().any(|(l, _)| *l == level));
    let shared = s.doc.numbering.nums.iter().filter(|n| n.abstract_id == aid).count() > 1;
    if has_override {
        if let Some(n) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|n| n.id == num)
            && let Some((_, lv)) = n.level_overrides.iter_mut().find(|(l, _)| *l == level)
        {
            f(lv);
        }
    } else if !shared {
        if let Some(a) = Arc::make_mut(&mut s.doc.numbering).abstracts.iter_mut().find(|a| a.id == aid)
            && let Some(lv) = a.levels.get_mut(usize::from(level))
        {
            f(lv);
        }
    } else if let Some(mut lv) = s.doc.numbering.level(num, level).cloned() {
        f(&mut lv);
        if let Some(n) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|n| n.id == num) {
            n.level_overrides.push((level, lv));
        }
    }
    touch_lists(s, &[num])
}

fn get(s: &mut Session, v: &Value) -> CmdResult {
    let num =
        p::u64(v, "num").map(|n| n.min(u32::MAX as u64) as u32).or_else(|| caret_list(s)).ok_or_else(|| CmdError::Failed("not in a list".into()))?;
    let levels = levels_of(s, num).ok_or_else(|| CmdError::Params("no such list".into()))?;
    Ok(json!({"num": num, "levels": levels.iter().map(level_json).collect::<Vec<_>>()}))
}

fn define(s: &mut Session, v: &Value) -> CmdResult {
    let given = v.get("levels").and_then(Value::as_array).ok_or_else(|| CmdError::Params("`levels` (array) is required".into()))?;
    // A wrong-typed customFormat is a caller mistake: show it at the API instead of dropping it.
    for (i, lv) in given.iter().enumerate() {
        if let Some(cf) = lv.get("customFormat")
            && !matches!(cf, Value::String(_) | Value::Null)
        {
            return Err(CmdError::Params(format!("`customFormat` for level {} must be a string or null", i)));
        }
    }
    let target = p::u64(v, "num").map(|n| n.min(u32::MAX as u64) as u32);
    let base = match target {
        Some(n) => levels_of(s, n).ok_or_else(|| CmdError::Params("no such list".into()))?,
        None => (0..LEVELS).map(default_level).collect(),
    };
    let levels: Vec<Level> = base
        .into_iter()
        .enumerate()
        .map(|(i, l)| match given.get(i) {
            Some(lv) if lv.is_object() => level_from(l, i, lv),
            _ => l,
        })
        .collect();
    let name = p::str(v, "name").map(|n| n.chars().take(64).collect::<String>()).filter(|n| !n.trim().is_empty());
    let num = match target {
        Some(n) => {
            // Change the list in place: every list sharing its definition follows.
            let aid = s.doc.numbering.num(n).map(|x| x.abstract_id).ok_or_else(|| CmdError::Params("no such list".into()))?;
            if let Some(a) = Arc::make_mut(&mut s.doc.numbering).abstracts.iter_mut().find(|a| a.id == aid) {
                a.levels = levels.clone();
                if name.is_some() {
                    a.name = name;
                }
            }
            if let Some(x) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|x| x.id == n) {
                x.level_overrides.clear();
            }
            let sharing: Vec<u32> = s.doc.numbering.nums.iter().filter(|x| x.abstract_id == aid).map(|x| x.id).collect();
            touch_lists(s, &sharing)?;
            n
        }
        None => Arc::make_mut(&mut s.doc.numbering).try_add_levels(name, levels.clone())?,
    };
    // Levels linked to a paragraph style number every paragraph in that style.
    let mut linked = Vec::new();
    for (i, l) in levels.iter().enumerate() {
        let Some(id) = l.style.as_deref().map(|st| s.doc.styles.find(st).map(|x| x.id.clone()).unwrap_or_else(|| st.to_string())) else { continue };
        if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
            st.para.numbering = Some(NumRef { num, level: i as u8 });
            linked.push(id);
        }
    }
    if !linked.is_empty() {
        touch_styles(s, &linked)?;
    }
    if p::bool(v, "apply").unwrap_or(true) {
        super::para::fmt(s, &|pp| {
            // Paragraphs already in a list keep their level.
            let level = pp.numbering.filter(|n| n.num != 0).map(|n| n.level).unwrap_or(0);
            pp.numbering = Some(NumRef { num, level });
            pp.indent_left = None;
            pp.indent_first = None;
            pp.indent_left_chars = None;
            pp.indent_first_chars = None;
            if pp.style.is_none() || pp.style.as_deref() == Some("Normal") {
                pp.style = Some("ListParagraph".into());
            }
        })?;
    }
    let mut r = sel_result(s)?;
    r["num"] = json!(num);
    Ok(r)
}

/// The heading-linked lists of the Multilevel List gallery's library, by preset id: level `i`
/// is linked to Heading `i + 1`.
fn preset_levels(preset: &str) -> Option<Vec<Level>> {
    use NumFormat as F;
    let levels = (0..LEVELS)
        .map(|i| {
            let n = i + 1;
            // Numbers start at the margin; each level's text a little further in.
            let at = |indent: f32| Level { indent, hanging: indent, style: Some(format!("Heading{n}")), ..Level::default() };
            let (format, text, indent) = match preset {
                "headings" => (F::Decimal, (1..=n).map(|k| format!("%{k}")).collect::<Vec<_>>().join("."), 21.6 + 7.2 * i as f32),
                "article" => match i {
                    0 => (F::UpperRoman, "Article %1.".to_string(), 0.0),
                    1 => (F::DecimalZero, "Section %1.%2".to_string(), 0.0),
                    _ => {
                        let f = [F::LowerLetter, F::LowerRoman, F::Decimal, F::LowerLetter, F::LowerRoman, F::LowerLetter, F::LowerRoman];
                        let t = if i < 4 {
                            format!("(%{n})")
                        } else if i < 7 {
                            format!("%{n})")
                        } else {
                            format!("%{n}.")
                        };
                        (f.get(i - 2).copied().unwrap_or(F::Decimal), t, 36.0 + 7.2 * (i - 2) as f32)
                    }
                },
                "outlineHeadings" => {
                    let f = [
                        F::UpperRoman,
                        F::UpperLetter,
                        F::Decimal,
                        F::LowerLetter,
                        F::Decimal,
                        F::LowerLetter,
                        F::LowerRoman,
                        F::LowerLetter,
                        F::LowerRoman,
                    ];
                    let t = match i {
                        0..=2 => format!("%{n}."),
                        3 => format!("%{n})"),
                        _ => format!("(%{n})"),
                    };
                    (f.get(i).copied().unwrap_or(F::Decimal), t, 36.0 * n as f32)
                }
                "chapter" if i == 0 => (F::Decimal, "Chapter %1".to_string(), 0.0),
                "chapter" => (F::None, String::new(), 0.0),
                _ => return None,
            };
            // "Section 1.01" shows the article number in digits (legal numbering).
            Some(Level { format, text, legal: preset == "article" && i == 1, ..at(indent) })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(levels)
}

/// A Multilevel List gallery preset: a new list linked to Heading 1–9. The heading styles carry
/// the number, so every heading (and every heading added later) is numbered. Paragraphs in a
/// Heading style keep their level; any other paragraph under the caret or selection (Normal,
/// Quote, Title…) becomes Heading 1, as in Word.
fn preset(s: &mut Session, v: &Value) -> CmdResult {
    let id = p::req_str(v, "preset")?;
    let levels = preset_levels(id).ok_or_else(|| CmdError::Params("`preset` must be headings, article, outlineHeadings or chapter".into()))?;
    let num = Arc::make_mut(&mut s.doc.numbering).try_add_levels(None, levels)?;
    let mut linked = Vec::new();
    for n in 1..=LEVELS as u8 {
        let id = super::para::ensure_heading_style(s, n);
        if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
            st.para.numbering = Some(NumRef { num, level: n - 1 });
            linked.push(id);
        }
    }
    touch_styles(s, &linked)?;
    super::para::fmt(s, &|pp| {
        // A heading keeps its style and level; any other paragraph (Normal, Quote, Title…)
        // becomes the first level's heading, Heading 1. The number comes from the style.
        if !pp.style.as_ref().is_some_and(|st| linked.contains(st)) {
            pp.style = linked.first().cloned();
        }
        pp.numbering = None;
        pp.indent_left = None;
        pp.indent_first = None;
        pp.indent_left_chars = None;
        pp.indent_first_chars = None;
    })?;
    let mut r = sel_result(s)?;
    r["num"] = json!(num);
    Ok(r)
}

/// Lay out again every paragraph in one of `nums` (directly or through its style).
pub(crate) fn touch_lists(s: &mut Session, nums: &[u32]) -> Result<(), CmdError> {
    let styles = s.doc.styles.clone();
    touch_where(s, &|p| styles.resolve_para(&p.props).numbering.is_some_and(|n| nums.contains(&n.num)))
}

/// Lay out again every paragraph in one of `styles`.
fn touch_styles(s: &mut Session, styles: &[String]) -> Result<(), CmdError> {
    touch_where(s, &|p| p.props.style.as_ref().is_some_and(|st| styles.contains(st)))
}

/// Lay out again every paragraph, in every story, that `f` picks.
fn touch_where(s: &mut Session, f: &dyn Fn(&wordcraft_doc::Paragraph) -> bool) -> Result<(), CmdError> {
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for story in stories {
        for path in s.doc.para_paths(story) {
            if s.doc.para(story, &path).is_some_and(f) {
                s.doc.para_mut(story, &path)?.touch();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::Document;
    use wordcraft_layout::Placed;

    use super::{Align, NumFormat, TextColor, Underline};
    use crate::Session;

    fn labels(s: &mut Session) -> Vec<String> {
        let l = s.layout();
        l.pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| if let Placed::Lines { para, l0: 0, .. } = i { para.label.as_ref().map(|lb| lb.text.clone()) } else { None })
            .collect()
    }

    /// #328: a custom three-level list numbers paragraphs 1. / 1.1. / a) and survives a save to
    /// .docx and back with every level setting.
    #[test]
    fn a_defined_multilevel_list_numbers_and_round_trips_through_docx() {
        let mut s = Session::new(Document::new());
        for (i, t) in ["One", "Two", "Three"].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
        }
        s.run("select.all", &json!({})).unwrap();
        let levels = json!([
            {"format": "decimal", "text": "%1.", "start": 1, "alignedAt": 0, "indentAt": 18, "follow": "tab", "tabAt": 24, "font": "Arial", "bold": true},
            {"format": "decimal", "text": "%1.%2.", "alignedAt": 18, "indentAt": 45, "follow": "space", "restartAfter": 1},
            {"format": "lowerLetter", "text": "%3)", "start": 1, "align": "right", "alignedAt": 54, "indentAt": 72, "follow": "nothing", "restartAfter": 0, "style": "Heading3"},
        ]);
        let r = s.run("list.define", &json!({"levels": levels, "name": "Spec"})).unwrap();
        let num = r["num"].as_u64().unwrap() as u32;
        // Second and third paragraphs one and two levels down.
        let paths = s.doc.para_paths(wordcraft_doc::StoryRef::Body);
        for (k, lvl) in [(1usize, 1u8), (2, 2)] {
            let p = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &paths[k]).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: lvl });
            p.touch();
        }
        s.relayout();
        assert_eq!(labels(&mut s), ["1.", "1.1.", "a)"]);

        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let mut b = Session::new(back);
        assert_eq!(labels(&mut b), ["1.", "1.1.", "a)"]);
        let got = b.run("list.get", &json!({"num": num})).unwrap();
        let want = s.run("list.get", &json!({"num": num})).unwrap();
        assert_eq!(got["levels"], want["levels"], "every level setting round-trips");
        let l = &got["levels"];
        assert_eq!((l[0]["tabAt"].as_f64(), l[0]["font"].as_str(), l[0]["bold"].as_bool()), (Some(24.0), Some("Arial"), Some(true)));
        assert_eq!((l[1]["follow"].as_str(), l[1]["alignedAt"].as_f64(), l[1]["indentAt"].as_f64()), (Some("space"), Some(18.0), Some(45.0)));
        assert_eq!((l[2]["restartAfter"].as_u64(), l[2]["align"].as_str(), l[2]["style"].as_str()), (Some(0), Some("right"), Some("Heading3")));
        assert_eq!(l[2]["follow"], "nothing");
        // Programmatic calls without levels are an error, not a dialog.
        assert!(s.run("list.define", &json!({})).is_err());
    }

    /// Review follow-up (PR #5317): editing a list neither silently keeps a stale custom pattern
    /// nor silently drops it.
    #[test]
    fn a_custom_pattern_survives_a_carried_round_trip_and_yields_to_a_chosen_format() {
        let mut s = Session::new(Document::new());
        s.run("text.insert", &json!({"text": "First"})).unwrap();
        let levels = json!([{"format": "decimal", "text": "[%1]", "customFormat": "0001, 0002, 0003, ...", "alignedAt": 0, "indentAt": 36}]);
        let num = s.run("list.define", &json!({"levels": levels})).unwrap()["num"].as_u64().unwrap() as u32;
        let paths = s.doc.para_paths(wordcraft_doc::StoryRef::Body);
        s.doc.para_mut(wordcraft_doc::StoryRef::Body, &paths[0]).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        s.relayout();
        assert_eq!(labels(&mut s), ["[0001]"]);
        // Re-defining with the levels as list.get reports them (what the dialog sends when the
        // user changed nothing) keeps the pattern - the dialog's round-trip must not cost data.
        let got = s.run("list.get", &json!({"num": num})).unwrap();
        s.run("list.define", &json!({"num": num, "levels": [&got["levels"][0]]})).unwrap();
        s.relayout();
        assert_eq!(labels(&mut s), ["[0001]"], "a carried pattern survives re-defining the same list");
        // Choosing a standard format instead (the dialog clears the carried pattern then) wins.
        let mut chosen = got["levels"][0].clone();
        chosen["format"] = json!("upperRoman");
        chosen["customFormat"] = json!(null);
        s.run("list.define", &json!({"num": num, "levels": [chosen]})).unwrap();
        s.relayout();
        // "[I]", not "[0001]": the chosen format numbers the label, the pattern is gone.
        assert_eq!(labels(&mut s), ["[I]"], "an explicitly chosen format replaces the pattern");
    }

    /// Review follow-up (PR #5317): a wrong-typed `customFormat` is a caller mistake and fails at
    /// the API; a string (recognized or not) is accepted under the documented policy.
    #[test]
    fn a_wrong_typed_custom_format_is_rejected() {
        let mut s = Session::new(Document::new());
        let err = s.run("list.define", &json!({"levels": [{"customFormat": 42}]})).unwrap_err();
        assert!(err.to_string().contains("customFormat"), "the error names the field: {err}");
        assert!(s.run("list.define", &json!({"levels": [{"customFormat": "0001, 0002, 0003, ..."}]})).is_ok());
        assert!(
            s.run("list.define", &json!({"levels": [{"customFormat": "0001, 0008, ..."}]})).is_ok(),
            "an unrecognized pattern is stored, not rejected"
        );
    }

    /// Each body paragraph's number as laid out (`None`: no number), and its style.
    fn numbered(s: &mut Session) -> Vec<(Option<String>, String)> {
        let l = s.layout();
        let labels: Vec<Option<String>> = l
            .pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| if let Placed::Lines { para, l0: 0, .. } = i { Some(para.label.as_ref().map(|lb| lb.text.clone())) } else { None })
            .collect();
        let styles = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.props.style.clone().unwrap_or_else(|| "Normal".into()));
        labels.into_iter().zip(styles).collect()
    }

    fn n(label: Option<&str>, style: &str) -> (Option<String>, String) {
        (label.map(str::to_string), style.to_string())
    }

    /// Paragraphs "One" (Heading 1), "Two" (Heading 2), "Three" (`third`), the caret in "One".
    fn headings(third: &str) -> Session {
        let mut s = Session::new(Document::new());
        for (i, (t, st)) in [("One", "Heading1"), ("Two", "Heading2"), ("Three", third)].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
            s.run("para.style", &json!({"style": st})).unwrap();
        }
        s.sel = crate::Selection::caret(wordcraft_doc::Pos::body(0, 0));
        s
    }

    /// #1793: the Multilevel List gallery's heading presets number headings through their styles
    /// (Word: One=1, Two=1.1, Three=2), keep the styles, and survive a save to .docx and back.
    #[test]
    fn a_heading_preset_numbers_headings_and_keeps_their_styles() {
        let mut s = headings("Heading1");
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        let want = [n(Some("1"), "Heading1"), n(Some("1.1"), "Heading2"), n(Some("2"), "Heading1")];
        assert_eq!(numbered(&mut s), want);
        // The number comes from the style, so a heading added later is numbered too.
        let h2 = s.doc.styles.get("Heading2").and_then(|st| st.para.numbering).unwrap();
        assert_eq!(h2.level, 1);
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(back.styles.get("Heading2").and_then(|st| st.para.numbering).map(|x| x.level), Some(1), "numPr on the style");
        let mut b = Session::new(back);
        assert_eq!(numbered(&mut b), want);
    }

    /// #5757: a list numbered in Thai digits shows them on the page, with the level's text around
    /// them (`๑.`, `(๒)`), and keeps its format through a save to .docx and back.
    #[test]
    fn a_thai_numbered_list_shows_thai_digits_and_survives_docx() {
        let mut s = Session::new(Document::new());
        for (i, t) in ["หนึ่ง", "สอง", "สาม", "a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
        }
        s.run("select.all", &json!({})).unwrap();
        let levels = json!([{"format": "thaiNumbers", "text": "%1.", "start": 1}]);
        s.run("list.define", &json!({"levels": levels})).unwrap();
        let page: Vec<Option<String>> = numbered(&mut s).into_iter().map(|x| x.0).collect();
        let want: Vec<Option<String>> =
            ["๑.", "๒.", "๓.", "๔.", "๕.", "๖.", "๗.", "๘.", "๙.", "๑๐.", "๑๑."].iter().map(|l| Some(l.to_string())).collect();
        assert_eq!(page, want);
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let mut b = Session::new(back);
        let again: Vec<Option<String>> = numbered(&mut b).into_iter().map(|x| x.0).collect();
        assert_eq!(again, want, "thaiNumbers survives .docx");
        // In parentheses too.
        let mut s = Session::new(Document::new());
        s.run("text.insert", &json!({"text": "x"})).unwrap();
        s.run("select.all", &json!({})).unwrap();
        s.run("list.define", &json!({"levels": [{"format": "thaiNumbers", "text": "(%1)", "start": 2}]})).unwrap();
        assert_eq!(numbered(&mut s)[0].0.as_deref(), Some("(๒)"));
    }

    /// #1793: the other heading presets of Word's List Library, level by level.
    #[test]
    fn every_heading_preset_numbers_three_heading_levels() {
        for (preset, want) in [
            ("headings", [Some("1"), Some("1.1"), Some("1.1.1")]),
            ("article", [Some("Article I."), Some("Section 1.01"), Some("(a)")]),
            ("outlineHeadings", [Some("I."), Some("A."), Some("1.")]),
            // The lower levels are "none" levels with no text: an empty label, as in Word (#4985).
            ("chapter", [Some("Chapter 1"), Some(""), Some("")]),
        ] {
            let mut s = headings("Heading3");
            s.run("list.multilevelPreset", &json!({"preset": preset})).unwrap();
            let got: Vec<Option<String>> = numbered(&mut s).into_iter().map(|x| x.0).collect();
            assert_eq!(got, want.map(|x| x.map(str::to_string)), "{preset}");
        }
        let mut s = headings("Heading3");
        assert!(s.run("list.multilevelPreset", &json!({"preset": "nope"})).is_err());
        assert!(s.run("list.multilevelPreset", &json!({})).is_err());
    }

    /// Paragraphs (text, style id), the selection from paragraph `from` to the end of `to`.
    fn doc(paras: &[(&str, &str)], from: usize, to: usize) -> Session {
        let mut s = Session::new(Document::new());
        for (i, (t, st)) in paras.iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
            s.run("para.style", &json!({"style": st})).unwrap();
        }
        let end = paras.get(to).map_or(0, |p| p.0.len());
        s.sel = crate::Selection { anchor: wordcraft_doc::Pos::body(from, 0), focus: wordcraft_doc::Pos::body(to, end) };
        s
    }

    /// #1793 (Word for Mac 16.113.4, 2026-10-16): with a caret or a selection, a heading preset
    /// leaves paragraphs already in a Heading style at their own style and level; every other
    /// selected paragraph (Normal, Quote, Title…) becomes Heading 1.
    #[test]
    fn a_heading_preset_keeps_headings_and_makes_other_paragraphs_heading_1() {
        let (h1, h2, h3) = ("Heading1", "Heading2", "Heading3");
        let cases: Vec<(Vec<(&str, &str)>, usize, usize, Vec<(Option<&str>, &str)>)> = vec![
            // All selected.
            (vec![("One", h1), ("Two", h2), ("Three", h3)], 0, 2, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("1.1.1"), h3)]),
            // No Heading 1 above.
            (vec![("Two", h2), ("Three", h3)], 0, 1, vec![(Some("1.1"), h2), (Some("1.1.1"), h3)]),
            (vec![("Body", "Normal"), ("Three", h3)], 0, 1, vec![(Some("1"), h1), (Some("1.1.1"), h3)]),
            (vec![("One", h1), ("Body", "Normal"), ("Two", h2)], 0, 2, vec![(Some("1"), h1), (Some("2"), h1), (Some("2.1"), h2)]),
            (vec![("One", h1), ("Two", h2), ("Body", "Normal")], 0, 2, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("2"), h1)]),
            // The caret in Two.
            (vec![("One", h1), ("Two", h2), ("Three", h3)], 1, 1, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("1.1.1"), h3)]),
            (vec![("Quote", "Quote"), ("Two", h2)], 0, 1, vec![(Some("1"), h1), (Some("1.1"), h2)]),
            (vec![("Title", "Title")], 0, 0, vec![(Some("1"), h1)]),
            // Body text after the selection stays unnumbered.
            (vec![("One", h1), ("After", "Normal")], 0, 0, vec![(Some("1"), h1), (None, "Normal")]),
        ];
        for (paras, from, to, want) in cases {
            let mut s = doc(&paras, from, to);
            s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
            let want: Vec<_> = want.into_iter().map(|(l, st)| n(l, st)).collect();
            assert_eq!(numbered(&mut s), want, "{paras:?} {from}..={to}");
        }
    }

    /// #1793 (Word for Mac): the caret alone in a Normal paragraph makes it Heading 1 numbered 1.
    #[test]
    fn a_heading_preset_on_a_lone_normal_paragraph_makes_it_heading_1() {
        let mut s = doc(&[("Body", "Normal")], 0, 0);
        s.sel = crate::Selection::caret(wordcraft_doc::Pos::body(0, 2));
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        assert_eq!(numbered(&mut s), [n(Some("1"), "Heading1")]);
    }

    /// #1793: one Undo takes the preset back: paragraph styles and the heading styles' numbers.
    #[test]
    fn undo_takes_a_heading_preset_back_in_one_step() {
        let mut s = doc(&[("Body", "Normal"), ("Two", "Heading2")], 0, 1);
        let before = numbered(&mut s);
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        assert_ne!(numbered(&mut s), before);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(numbered(&mut s), before);
        for n in 1..=9 {
            assert_eq!(s.doc.styles.get(&format!("Heading{n}")).and_then(|st| st.para.numbering), None, "Heading{n}");
        }
    }

    /// GEOAPP-1996: selecting a list label lets Font commands format the numbering without
    /// altering item text, stays active across consecutive formatting commands, supports Undo,
    /// isolates restarted lists sharing an abstract definition, and round-trips through DOCX.
    #[test]
    fn selecting_list_label_formats_numbers_without_touching_item_text_and_round_trips() {
        let mut s = Session::new(Document::from_text("First\nSecond"));
        s.run("select.all", &json!({})).unwrap();
        s.run("para.numbering", &json!({})).unwrap();
        let num = s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;

        // Select the list label on item 1.
        let sel = s.run("select.listLabel", &json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();
        assert_eq!(sel["selected"]["num"], json!(num));
        assert_eq!(sel["selected"]["level"], json!(0));
        assert!(s.list_label_selection().is_some());
        let st0 = s.run("format.state", &json!({})).unwrap();
        assert_eq!(st0["bold"], json!(false));

        // Bold, italic, underline, color, size, growFont, highlight all apply to the label only.
        s.run("format.bold", &json!({})).unwrap();
        assert!(s.list_label_selection().is_some(), "selection stays active after format.bold");
        assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
        s.run("format.italic", &json!({})).unwrap();
        s.run("format.underline", &json!({})).unwrap();
        s.run("format.color", &json!({"color": "C00000"})).unwrap();
        s.run("format.size", &json!({"size": 14})).unwrap();
        s.run("format.growFont", &json!({})).unwrap();
        s.run("format.highlight", &json!({"color": "yellow"})).unwrap();

        let lv = s.doc.numbering.level(num, 0).unwrap();
        assert_eq!(lv.chr.bold, Some(true));
        assert_eq!(lv.chr.italic, Some(true));
        assert_eq!(lv.chr.underline, Some(Underline::Single));
        assert_eq!(lv.chr.color, TextColor::parse("C00000"));
        assert_eq!(lv.chr.size, Some(16.0));
        assert_eq!(lv.chr.highlight, Some(wordcraft_doc::props::Highlight::Yellow));

        // Item text itself remains unformatted.
        for i in [0usize, 1] {
            let p = s.doc.para_at(&wordcraft_doc::Pos::body(i, 0)).unwrap();
            assert_eq!(p.props_of_char(0).bold, None, "item {i} text stays unbolded");
            assert_eq!(p.props_of_char(0).color, None, "item {i} text keeps default color");
        }

        // DOCX round-trip preserves the formatted numbering.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let back_num = back.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;
        let blv = back.numbering.level(back_num, 0).unwrap();
        assert_eq!(blv.chr.bold, Some(true));
        assert_eq!(blv.chr.italic, Some(true));
        assert_eq!(blv.chr.underline, Some(Underline::Single));
        assert_eq!(blv.chr.color, TextColor::parse("C00000"));
        assert_eq!(blv.chr.size, Some(16.0));

        // Clear formatting clears only the numbering's character formatting, keeping the list.
        s.run("format.clear", &json!({})).unwrap();
        assert_eq!(s.doc.numbering.level(num, 0).unwrap().chr.bold, None);
        assert_eq!(s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.map(|n| n.num), Some(num));

        // Undo restores the formatted numbering and list-label selection.
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.numbering.level(num, 0).unwrap().chr.bold, Some(true));
        assert!(s.list_label_selection().is_some());

        // Restarting item 2 shares the abstract definition; formatting item 2's label isolates it.
        s.run("caret.set", &json!({"pos": wordcraft_doc::Pos::body(1, 0)})).unwrap();
        assert!(s.list_label_selection().is_none(), "caret.set clears list-label selection");
        s.run("para.restartNumbering", &json!({})).unwrap();
        let num2 = s.doc.para_at(&wordcraft_doc::Pos::body(1, 0)).unwrap().props.numbering.unwrap().num;
        assert_ne!(num, num2);
        s.run("select.listLabel", &json!({"pos": wordcraft_doc::Pos::body(1, 0)})).unwrap();
        s.run("format.bold", &json!({"value": false})).unwrap();
        assert_eq!(s.doc.numbering.level(num, 0).unwrap().chr.bold, Some(true), "first list stays bold");
        assert_eq!(s.doc.numbering.level(num2, 0).unwrap().chr.bold, Some(false), "restarted list is unbolded");

        // Escape (select.collapse) clears list-label selection.
        s.run("select.collapse", &json!({})).unwrap();
        assert!(s.list_label_selection().is_none());
    }

    /// GEOAPP-1996: `para.defineNumber` supports font formatting, updates a contiguous list in
    /// place, validates bad parameters, and round-trips through DOCX.
    #[test]
    fn define_number_formats_existing_list_in_place_and_round_trips() {
        let mut s = Session::new(Document::from_text("First\nSecond"));
        s.run("select.all", &json!({})).unwrap();
        s.run("para.numbering", &json!({})).unwrap();
        let num = s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;
        s.run("caret.set", &json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();

        s.run(
            "para.defineNumber",
            &json!({
                "format": "upperRoman",
                "text": "%1)",
                "font": "Georgia",
                "size": 14,
                "bold": true,
                "italic": true,
                "underline": true,
                "strike": true,
                "color": "0000FF",
                "align": "right",
            }),
        )
        .unwrap();
        assert_eq!(labels(&mut s), ["I)", "II)"]);
        assert_eq!(s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num, num);
        assert_eq!(s.doc.para_at(&wordcraft_doc::Pos::body(1, 0)).unwrap().props.numbering.unwrap().num, num);

        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let bn = back.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap();
        let blv = back.numbering.level(bn.num, 0).unwrap();
        assert_eq!(blv.format, NumFormat::UpperRoman);
        assert_eq!(blv.text, "%1)");
        assert_eq!(blv.align, Align::Right);
        assert_eq!(blv.chr.font.as_deref(), Some("Georgia"));
        assert_eq!(blv.chr.size, Some(14.0));
        assert_eq!(blv.chr.bold, Some(true));
        assert_eq!(blv.chr.italic, Some(true));
        assert_eq!(blv.chr.underline, Some(Underline::Single));
        assert_eq!(blv.chr.strike, Some(true));
        assert_eq!(blv.chr.color, TextColor::parse("0000FF"));

        // Partial in-place updates omit format/text and preserve the existing numbering style.
        s.run("para.defineNumber", &json!({"color": "008000"})).unwrap();
        assert_eq!(labels(&mut s), ["I)", "II)"]);
        let lv_after = s.doc.numbering.level(num, 0).unwrap();
        assert_eq!(lv_after.format, NumFormat::UpperRoman);
        assert_eq!(lv_after.text, "%1)");
        assert_eq!(lv_after.chr.color, TextColor::parse("008000"));

        // Invalid params fail cleanly without modifying the document.
        let before = s.doc.clone();
        for junk in [json!({"size": 0}), json!({"size": "big"}), json!({"bold": "yes"}), json!({"color": "notacolor"}), json!({"align": "middle"})] {
            assert!(s.run("para.defineNumber", &junk).is_err(), "{junk}");
        }
        assert_eq!(s.doc, before);
    }

    /// GEOAPP-1996 (R1 M2): `para.defineNumber` accepts `null` to reset font overrides back to
    /// inherited (`None`) and preserves non-Single underline styles across partial updates.
    #[test]
    fn define_number_resets_overrides_with_null_and_preserves_underline_variant() {
        let mut s = Session::new(Document::from_text("One\nTwo"));
        s.run("select.all", &json!({})).unwrap();
        s.run("para.numbering", &json!({})).unwrap();
        let num = s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;
        s.run("caret.set", &json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();

        s.run(
            "para.defineNumber",
            &json!({
                "bold": true,
                "italic": true,
                "underline": "double",
                "strike": true,
                "color": "C00000",
                "size": 14,
                "font": "Georgia",
            }),
        )
        .unwrap();
        let lv = s.doc.numbering.level(num, 0).unwrap();
        assert_eq!(lv.chr.underline, Some(Underline::Double));

        // Changing only alignment preserves Underline::Double and every other font override.
        s.run("para.defineNumber", &json!({"align": "right"})).unwrap();
        let lv = s.doc.numbering.level(num, 0).unwrap();
        assert_eq!(lv.align, Align::Right);
        assert_eq!(lv.chr.underline, Some(Underline::Double));
        assert_eq!(lv.chr.bold, Some(true));

        // Explicit nulls reset overrides back to inherited (`None`).
        s.run(
            "para.defineNumber",
            &json!({
                "font": null,
                "size": null,
                "bold": null,
                "italic": null,
                "underline": null,
                "strike": null,
                "color": null,
            }),
        )
        .unwrap();
        let lv = s.doc.numbering.level(num, 0).unwrap();
        assert_eq!(lv.chr.font, None);
        assert_eq!(lv.chr.font_cs, None);
        assert_eq!(lv.chr.size, None);
        assert_eq!(lv.chr.size_cs, None);
        assert_eq!(lv.chr.bold, None);
        assert_eq!(lv.chr.bold_cs, None);
        assert_eq!(lv.chr.italic, None);
        assert_eq!(lv.chr.italic_cs, None);
        assert_eq!(lv.chr.underline, None);
        assert_eq!(lv.chr.strike, None);
        assert_eq!(lv.chr.color, None);
    }

    /// GEOAPP-1996 (R1 M3): on a multi-level selection within the same list, `para.defineNumber`
    /// updates only the focus level and does not overwrite other levels' templates or formatting.
    #[test]
    fn define_number_on_multilevel_selection_updates_only_focus_level() {
        let mut s = Session::new(Document::from_text("Top\nSub"));
        s.run("select.all", &json!({})).unwrap();
        s.run("para.numbering", &json!({})).unwrap();
        // Demote second paragraph to level 1.
        s.run("caret.set", &json!({"pos": wordcraft_doc::Pos::body(1, 0)})).unwrap();
        s.run("para.indent", &json!({})).unwrap();
        let n0 = s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap();
        let n1 = s.doc.para_at(&wordcraft_doc::Pos::body(1, 0)).unwrap().props.numbering.unwrap();
        assert_eq!(n0.num, n1.num);
        assert_eq!((n0.level, n1.level), (0, 1));
        let lv0_before = s.doc.numbering.level(n0.num, 0).unwrap().clone();

        // Select across both paragraphs with focus on level 1.
        s.sel = crate::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(1, 3) };
        s.run("para.defineNumber", &json!({"format": "lowerRoman", "text": "%2)", "bold": true})).unwrap();

        let lv0 = s.doc.numbering.level(n0.num, 0).unwrap();
        let lv1 = s.doc.numbering.level(n0.num, 1).unwrap();
        assert_eq!(lv0.format, lv0_before.format, "level 0 format must not be overwritten");
        assert_eq!(lv0.text, lv0_before.text, "level 0 template must not be overwritten with %2)");
        assert_eq!(lv0.chr.bold, None, "level 0 font formatting stays inherited");
        assert_eq!(lv1.format, NumFormat::LowerRoman);
        assert_eq!(lv1.text, "%2)");
        assert_eq!(lv1.chr.bold, Some(true));
        assert_eq!(labels(&mut s), ["1.", "i)"]);
    }

    /// GEOAPP-1988 (R2 M1): `para.defineNumber` clears `custom_format` when an explicit `format`
    /// is supplied without `customFormat`, preserves `custom_format` on font/alignment-only edits
    /// or when `customFormat` is carried alongside `format`, and rejects wrong-typed values.
    #[test]
    fn define_number_clears_or_preserves_custom_format() {
        for fallback in [NumFormat::Decimal, NumFormat::Bullet, NumFormat::None] {
            let mut s = Session::new(Document::from_text("First\nSecond"));
            s.run("select.all", &json!({})).unwrap();
            let num = s
                .run(
                    "list.define",
                    &json!({"levels": [{
                        "format": fallback.ooxml(),
                        "customFormat": "0001, 0002, 0003, ...",
                        "text": "[%1]",
                    }]}),
                )
                .unwrap()["num"]
                .as_u64()
                .unwrap() as u32;
            s.run("caret.set", &json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();
            assert_eq!(labels(&mut s), ["[0001]", "[0002]"], "fallback={fallback:?}");

            // 1. Font/alignment-only edit omits `format` and preserves `[0001]`.
            s.run("para.defineNumber", &json!({"bold": true, "align": "right"})).unwrap();
            assert_eq!(labels(&mut s), ["[0001]", "[0002]"], "font/align edit keeps custom_format ({fallback:?})");
            let lv = s.doc.numbering.level(num, 0).unwrap();
            assert_eq!(lv.custom_format.as_deref(), Some("0001, 0002, 0003, ..."));
            assert_eq!(lv.format, fallback);
            assert_eq!(lv.chr.bold, Some(true));
            assert_eq!(lv.align, Align::Right);

            // 2. Carrying `customFormat` alongside `format` preserves `[0001]`.
            s.run("para.defineNumber", &json!({"format": fallback.ooxml(), "customFormat": "0001, 0002, 0003, ...", "color": "008000"})).unwrap();
            assert_eq!(labels(&mut s), ["[0001]", "[0002]"], "carried customFormat keeps [0001] ({fallback:?})");
            assert_eq!(s.doc.numbering.level(num, 0).unwrap().chr.color, TextColor::parse("008000"));

            // 3. Explicit `format` without `customFormat` clears `custom_format` (`upperRoman`).
            s.run("para.defineNumber", &json!({"format": "upperRoman"})).unwrap();
            assert_eq!(labels(&mut s), ["[I]", "[II]"], "upperRoman replaces [0001] ({fallback:?})");
            let lv = s.doc.numbering.level(num, 0).unwrap();
            assert_eq!(lv.format, NumFormat::UpperRoman);
            assert_eq!(lv.custom_format, None);

            // 4. Restore `[0001]`, then switch to `decimal` without `customFormat` -> `[1]`.
            s.run("para.defineNumber", &json!({"format": fallback.ooxml(), "customFormat": "0001, 0002, 0003, ..."})).unwrap();
            assert_eq!(labels(&mut s), ["[0001]", "[0002]"]);
            s.run("para.defineNumber", &json!({"format": "decimal"})).unwrap();
            assert_eq!(labels(&mut s), ["[1]", "[2]"], "decimal replaces [0001] ({fallback:?})");
            assert_eq!(s.doc.numbering.level(num, 0).unwrap().custom_format, None);

            // 5. Explicit `customFormat: null` clears `custom_format`; non-string fails cleanly.
            s.run("para.defineNumber", &json!({"customFormat": "0001, 0002, 0003, ..."})).unwrap();
            assert_eq!(labels(&mut s), ["[0001]", "[0002]"]);
            let before = s.doc.clone();
            assert!(s.run("para.defineNumber", &json!({"customFormat": 42})).is_err());
            assert_eq!(s.doc, before);
            s.run("para.defineNumber", &json!({"customFormat": null})).unwrap();
            assert_eq!(labels(&mut s), ["[1]", "[2]"]);
            assert_eq!(s.doc.numbering.level(num, 0).unwrap().custom_format, None);
        }
    }
}
