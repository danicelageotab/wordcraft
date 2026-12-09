use super::format::fmt;
use super::{CmdError, CmdResult, LineSpacing, ListKind, NumRef, ParaProps, Session, Style, StyleKind, Value, json, p, sel_result};
use std::sync::Arc;

/// Toggle lists using effective paragraph numbering; an explicit off request removes numbering.
pub(super) fn list(s: &mut Session, v: &Value, default: ListKind) -> CmdResult {
    let kind = p::str(v, "kind").and_then(ListKind::parse).unwrap_or(default);
    let off = p::bool(v, "off").unwrap_or(false);
    let a = s.sel.ordered().0;
    // Toggle: if every selected paragraph already has this kind of list, remove it.
    let current: Vec<Option<NumRef>> = crate::cmd::selected_paths(s)
        .iter()
        .map(|p| s.doc.para(a.story, p).and_then(|x| s.doc.styles.resolve_para(&x.props).numbering).filter(|n| n.num != 0))
        .collect();
    let same_kind = |n: &NumRef| {
        let want = wordcraft_doc::numbering::levels_for(kind);
        // Is the list's level `i` (with this list's own overrides) the preset's level `i`?
        let level_is = |i: u8, with_text: bool| match (s.doc.numbering.level(n.num, i), want.get(usize::from(i))) {
            (Some(l), Some(w)) => {
                (w.format == wordcraft_doc::section::NumFormat::Bullet) == (l.format == wordcraft_doc::section::NumFormat::Bullet)
                    // A named preset is the same one only in its number style and text: "1." and "A." are
                    // both `%1.`, so picking one over the other changes the list, not switches it off (#4281).
                    && (!with_text || (w.text == l.text && w.format == l.format))
            }
            _ => false,
        };
        let named = p::str(v, "kind").is_some();
        // A named preset is told by its first level as well as the paragraph's own, as deeper levels of
        // two presets can look alike; unless the list starts with the other kind of marker (a bullet
        // above numbers, or the reverse), where the paragraph's own level decides.
        let is_bullet = |i: u8| s.doc.numbering.level(n.num, i).map(|l| l.format == wordcraft_doc::section::NumFormat::Bullet);
        let one_kind_throughout = is_bullet(0) == is_bullet(n.level);
        level_is(n.level, named) && (!named || !one_kind_throughout || level_is(0, true))
    };
    let remove = off || (!current.is_empty() && current.iter().all(|n| n.as_ref().is_some_and(same_kind)));
    if remove {
        let keep_list_style = s.doc.styles.resolve_para(&ParaProps { style: Some("ListParagraph".into()), ..Default::default() }).numbering.is_some();
        return fmt(s, &|p| {
            p.numbering = Some(NumRef { num: 0, level: 0 });
            p.indent_left = None;
            p.indent_first = None;
            p.indent_left_chars = None;
            p.indent_first_chars = None;
            if p.style.as_deref() == Some("ListParagraph") && !keep_list_style {
                p.style = None;
            }
        });
    }
    // Continue the list of the previous paragraph if it has the same kind, skipping over
    // unnumbered ListParagraph continuation lines (Backspace at the start of a list item).
    let prev_num = {
        let all = s.doc.para_paths(a.story);
        all.iter()
            .rev()
            .filter(|q| **q < a.path)
            .find_map(|q| {
                let p = s.doc.para(a.story, q)?;
                if let Some(n) = s.doc.styles.resolve_para(&p.props).numbering.filter(|n| n.num != 0) {
                    return Some(Some(n));
                }
                if p.props.style.as_deref() == Some("ListParagraph") { None } else { Some(None) }
            })
            .flatten()
            .filter(|n| same_kind(&NumRef { level: 0, ..*n }))
    };
    let num = match prev_num {
        Some(n) => n.num,
        None => match kind {
            ListKind::Bullet | ListKind::BulletChar(_) => match s.doc.numbering.find_kind(kind) {
                Some(n) => n,
                None => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
            },
            _ => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
        },
    };
    fmt(s, &|p| {
        let level = p.numbering.filter(|n| n.num != 0).map(|n| n.level).unwrap_or(0);
        p.numbering = Some(NumRef { num, level });
        p.indent_left = None;
        p.indent_first = None;
        p.indent_left_chars = None;
        p.indent_first_chars = None;
        if p.style.is_none() || p.style.as_deref() == Some("Normal") {
            p.style = Some("ListParagraph".into());
        }
    })
}

/// Numbering context at the caret for list continuation and Set Numbering Value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListNumberInfo {
    pub in_numbered_list: bool,
    pub can_continue: bool,
    pub current_value: u32,
    pub next_previous_value: Option<u32>,
}

/// Effective paragraph numbering (direct or inherited from style), ignoring `num == 0`.
fn resolved_para_numbering(doc: &wordcraft_doc::Document, para: &wordcraft_doc::Paragraph) -> Option<NumRef> {
    doc.styles.resolve_para(&para.props).numbering.filter(|n| n.num != 0)
}

/// Effective paragraph numbering (direct or inherited from style), ignoring `num == 0`.
pub(crate) fn resolved_numbering(doc: &wordcraft_doc::Document, story: wordcraft_doc::StoryRef, path: &wordcraft_doc::Path) -> Option<NumRef> {
    doc.para(story, path).and_then(|p| resolved_para_numbering(doc, p))
}

fn is_numbered_level(doc: &wordcraft_doc::Document, n: NumRef) -> bool {
    doc.numbering
        .level(n.num, n.level)
        .is_some_and(|l| !matches!(l.format, wordcraft_doc::section::NumFormat::Bullet | wordcraft_doc::section::NumFormat::None))
}

fn is_continuable_numbered(doc: &wordcraft_doc::Document, n: NumRef, target_style: Option<&str>) -> bool {
    doc.numbering.level(n.num, n.level).is_some_and(|l| {
        !matches!(l.format, wordcraft_doc::section::NumFormat::Bullet | wordcraft_doc::section::NumFormat::None)
            && (l.style.is_none() || l.style.as_deref() == target_style)
    })
}

/// Whether `old` on `para` is a numbered list whose trailing items may be rebound onto `prev`
/// without hijacking document-wide bullet lists, style-linked headings, or style-inherited lists.
fn is_rebindable_numbered(
    doc: &wordcraft_doc::Document,
    para: &wordcraft_doc::Paragraph,
    old: NumRef,
    prev: NumRef,
    target_style: Option<&str>,
) -> bool {
    if !is_continuable_numbered(doc, old, target_style) {
        return false;
    }
    let old_style = doc.numbering.level(old.num, old.level).and_then(|l| l.style.as_deref());
    let prev_style = doc.numbering.level(prev.num, prev.level).and_then(|l| l.style.as_deref());
    if old_style.is_some() && old_style != prev_style {
        return false;
    }
    let direct = para.props.numbering.is_some_and(|n| n.num == old.num);
    direct || (old_style.is_some() && old_style == prev_style)
}

/// Walk paragraphs strictly before `before` in reverse document order without allocating paths.
fn find_para_before<T>(
    blocks: &wordcraft_doc::Blocks,
    before: Option<&[u32]>,
    depth: usize,
    f: &mut impl FnMut(&wordcraft_doc::Paragraph) -> Option<T>,
) -> Option<T> {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return None;
    }
    let limit = match before {
        None => blocks.len(),
        Some([]) => return None,
        Some([target_idx, rest @ ..]) => {
            let idx = *target_idx as usize;
            if rest.len() >= 3
                && let Some(blk) = blocks.get(idx)
                && let wordcraft_doc::Block::Table(t) = &**blk
            {
                let target_r = rest[0] as usize;
                let target_c = rest[1] as usize;
                let cell_rest = &rest[2..];
                if let Some(row) = t.rows.get(target_r) {
                    if let Some(cell) = row.cells.get(target_c)
                        && let Some(hit) = find_para_before(&cell.blocks, Some(cell_rest), depth + 1, f)
                    {
                        return Some(hit);
                    }
                    for cell in row.cells.iter().take(target_c).rev() {
                        if let Some(hit) = find_para_before(&cell.blocks, None, depth + 1, f) {
                            return Some(hit);
                        }
                    }
                }
                for row in t.rows.iter().take(target_r).rev() {
                    for cell in row.cells.iter().rev() {
                        if let Some(hit) = find_para_before(&cell.blocks, None, depth + 1, f) {
                            return Some(hit);
                        }
                    }
                }
            }
            idx.min(blocks.len())
        }
    };
    for blk in blocks[..limit].iter().rev() {
        match &**blk {
            wordcraft_doc::Block::Para(p) => {
                if let Some(hit) = f(p) {
                    return Some(hit);
                }
            }
            wordcraft_doc::Block::Table(t) => {
                for row in t.rows.iter().rev() {
                    for cell in row.cells.iter().rev() {
                        if let Some(hit) = find_para_before(&cell.blocks, None, depth + 1, f) {
                            return Some(hit);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Walk paragraphs strictly before `before` in forward document order without allocating paths.
fn for_each_para_before(blocks: &wordcraft_doc::Blocks, before: Option<&[u32]>, depth: usize, f: &mut impl FnMut(&wordcraft_doc::Paragraph)) {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return;
    }
    let limit = match before {
        None => blocks.len(),
        Some([]) => return,
        Some([target_idx, ..]) => (*target_idx as usize).min(blocks.len()),
    };
    for blk in &blocks[..limit] {
        match &**blk {
            wordcraft_doc::Block::Para(p) => f(p),
            wordcraft_doc::Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        for_each_para_before(&cell.blocks, None, depth + 1, f);
                    }
                }
            }
        }
    }
    if let Some([target_idx, rest @ ..]) = before
        && rest.len() >= 3
        && let Some(blk) = blocks.get(*target_idx as usize)
        && let wordcraft_doc::Block::Table(t) = &**blk
    {
        let target_r = rest[0] as usize;
        let target_c = rest[1] as usize;
        let cell_rest = &rest[2..];
        for row in t.rows.iter().take(target_r) {
            for cell in &row.cells {
                for_each_para_before(&cell.blocks, None, depth + 1, f);
            }
        }
        if let Some(row) = t.rows.get(target_r) {
            for cell in row.cells.iter().take(target_c) {
                for_each_para_before(&cell.blocks, None, depth + 1, f);
            }
            if let Some(cell) = row.cells.get(target_c) {
                for_each_para_before(&cell.blocks, Some(cell_rest), depth + 1, f);
            }
        }
    }
}

/// Nearest preceding numbered paragraph in `story` strictly before `before`, skipping plain text,
/// bullets, and heading-linked lists unrelated to `target_style`.
pub(crate) fn preceding_numbered_list(
    doc: &wordcraft_doc::Document,
    story: wordcraft_doc::StoryRef,
    before: &wordcraft_doc::Path,
    target_style: Option<&str>,
) -> Option<NumRef> {
    if doc.numbering.nums.is_empty() {
        return None;
    }
    let blocks = doc.story(story)?;
    find_para_before(blocks, Some(&before.0), 0, &mut |p| resolved_para_numbering(doc, p).filter(|n| is_continuable_numbered(doc, *n, target_style)))
}

fn level_can_contain_space(def: &wordcraft_doc::numbering::Level) -> bool {
    def.text.contains(' ')
        || matches!(
            def.format,
            wordcraft_doc::section::NumFormat::NumberInDash
                | wordcraft_doc::section::NumFormat::CardinalText
                | wordcraft_doc::section::NumFormat::OrdinalText
        )
}

fn any_level_can_contain_space(doc: &wordcraft_doc::Document) -> bool {
    doc.numbering
        .abstracts
        .iter()
        .flat_map(|a| &a.levels)
        .chain(doc.numbering.nums.iter().flat_map(|n| n.level_overrides.iter().map(|(_, l)| l)))
        .any(level_can_contain_space)
}

fn label_could_match(def: &wordcraft_doc::numbering::Level, typed_label: &str) -> bool {
    if typed_label.contains(' ') && !level_can_contain_space(def) {
        return false;
    }
    let Some(first) = def.text.find('%') else { return false };
    let Some(last) = def.text.rfind('%') else { return false };
    let Some(after_last) = def.text.get(last + 2..) else { return false };
    let lit_prefix = &def.text[..first];
    if !typed_label.starts_with(lit_prefix) || !typed_label.ends_with(after_last) {
        return false;
    }
    if typed_label.len() < lit_prefix.len() + after_last.len() {
        return false;
    }
    if first == last && def.format == wordcraft_doc::section::NumFormat::Decimal {
        let mid = &typed_label[lit_prefix.len()..typed_label.len() - after_last.len()];
        return !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit());
    }
    true
}

/// If `typed_label` (text before a typed space at paragraph start) matches the next label of the
/// nearest preceding numbered list in `story`, return the `NumRef` that continues that list.
pub(crate) fn continue_list_from_typed_label(
    doc: &wordcraft_doc::Document,
    story: wordcraft_doc::StoryRef,
    at: &wordcraft_doc::Path,
    target_style: Option<&str>,
    typed_label: &str,
) -> Option<NumRef> {
    if doc.numbering.nums.is_empty() || typed_label.is_empty() || typed_label.len() > 64 || typed_label.contains('\n') {
        return None;
    }
    if typed_label.contains(' ') && !any_level_can_contain_space(doc) {
        return None;
    }
    let prev = preceding_numbered_list(doc, story, at, target_style)?;
    let max_level = prev.level.min(8);
    let plausible = (0..=max_level).any(|lv| doc.numbering.level(prev.num, lv).is_some_and(|def| label_could_match(def, typed_label)));
    if !plausible {
        return None;
    }
    let blocks = doc.story(story)?;
    let index = wordcraft_doc::numbering::NumberingIndex::new(&doc.numbering);
    let mut counters = wordcraft_doc::numbering::Counters::default();
    for_each_para_before(blocks, Some(&at.0), 0, &mut |p| {
        if let Some(n) = resolved_para_numbering(doc, p) {
            let _ = counters.next_label_indexed(&index, n.num, n.level);
        }
    });
    for lv in 0..=max_level {
        let mut probe = counters.clone();
        if let Some((expected, _)) = probe.next_label_indexed(&index, prev.num, lv)
            && expected == typed_label
        {
            return Some(NumRef { num: prev.num, level: lv });
        }
    }
    None
}

pub(crate) fn can_continue_numbering(s: &Session) -> Option<&'static str> {
    let first = s.sel.ordered().0;
    let target_style = s.doc.para_at(&first).and_then(|p| p.props.style.as_deref());
    let Some(prev) = preceding_numbered_list(&s.doc, first.story, &first.path, target_style) else {
        return Some("no previous numbered list");
    };
    let paths = crate::cmd::selected_paths(s);
    if !paths.is_empty() && paths.iter().all(|p| resolved_numbering(&s.doc, first.story, p).is_some_and(|n| n.num == prev.num)) {
        return Some("already continuing previous list");
    }
    None
}

pub(crate) fn can_restart_numbering(s: &Session) -> Option<&'static str> {
    let f = &s.sel.focus;
    if resolved_numbering(&s.doc, f.story, &f.path).is_some_and(|n| is_numbered_level(&s.doc, n)) { None } else { Some("not in a numbered list") }
}

pub(crate) fn can_set_numbering_value(s: &Session) -> Option<&'static str> {
    if can_restart_numbering(s).is_none() || can_continue_numbering(s).is_none() { None } else { Some("not in or after a numbered list") }
}

/// Compute numbering info at the caret for UI menus and the Set Numbering Value dialog.
pub fn caret_list_number_info(s: &Session) -> Option<ListNumberInfo> {
    let in_numbered_list = can_restart_numbering(s).is_none();
    let can_continue = can_continue_numbering(s).is_none();
    if !in_numbered_list && !can_continue {
        return None;
    }
    let f = &s.sel.focus;
    let first = s.sel.ordered().0;
    let target_style = s.doc.para_at(&first).and_then(|p| p.props.style.as_deref());
    let prev = can_continue.then(|| preceding_numbered_list(&s.doc, first.story, &first.path, target_style)).flatten();
    let cur = resolved_numbering(&s.doc, f.story, &f.path);
    let index = wordcraft_doc::numbering::NumberingIndex::new(&s.doc.numbering);
    let mut counters = wordcraft_doc::numbering::Counters::default();
    if let Some(blocks) = s.doc.story(f.story) {
        for_each_para_before(blocks, Some(&f.path.0), 0, &mut |p| {
            if let Some(n) = resolved_para_numbering(&s.doc, p) {
                let _ = counters.next_label_indexed(&index, n.num, n.level);
            }
        });
    }
    let next_previous_value = prev.and_then(|p| {
        let lv = cur.map_or(0, |c| c.level);
        let mut probe = counters.clone();
        let _ = probe.next_label_indexed(&index, p.num, lv)?;
        probe.values_indexed(&index, p.num).map(|v| v[usize::from(lv.min(8))])
    });
    let current_value = if let Some(c) = cur.filter(|_| in_numbered_list) {
        let _ = counters.next_label_indexed(&index, c.num, c.level);
        counters.values_indexed(&index, c.num).map_or(1, |v| v[usize::from(c.level.min(8))])
    } else {
        next_previous_value.unwrap_or(1)
    };
    Some(ListNumberInfo { in_numbered_list, can_continue, current_value, next_previous_value })
}

/// Rebind paragraphs of `old_num` after `after` (skipping intervening unnumbered text) to
/// `new_num`, stopping if a paragraph belongs to a higher level than `min_level`.
fn rebind_following(
    s: &mut Session,
    story: wordcraft_doc::StoryRef,
    after: &wordcraft_doc::Path,
    old_num: u32,
    new_num: u32,
    min_level: u8,
) -> Result<(), CmdError> {
    let paths: Vec<_> = s.doc.para_paths(story).into_iter().filter(|p| p > after).collect();
    for path in paths {
        let Some(x) = resolved_numbering(&s.doc, story, &path) else { continue };
        if x.num != old_num {
            continue;
        }
        if x.level < min_level {
            break;
        }
        let para = s.doc.para_mut(story, &path)?;
        para.props.numbering = Some(NumRef { num: new_num, level: x.level });
        para.touch();
    }
    Ok(())
}

/// Allocate a restarted `num` based on `base_num`, overriding only `level`'s start to `value`.
fn restart_at(s: &mut Session, base_num: u32, level: u8, value: u32) -> Result<u32, CmdError> {
    let new = Arc::make_mut(&mut s.doc.numbering).restart(base_num).ok_or_else(|| CmdError::Failed("bad list".into()))?;
    if let Some(num) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|x| x.id == new) {
        num.start_overrides = vec![(level, value)];
    }
    Ok(new)
}

/// Create an independent list (fresh `AbstractNum` + `Num`) cloned from `base_num`'s effective
/// levels, with `level` starting at `value`. Used when starting a new list so its counters never
/// share state with `base_num`'s abstract list.
fn clone_list_starting_at(s: &mut Session, base_num: u32, level: u8, value: u32) -> Result<u32, CmdError> {
    let abs = s.doc.numbering.abstract_of(base_num).ok_or_else(|| CmdError::Failed("bad list".into()))?;
    let src_num = s.doc.numbering.num(base_num).ok_or_else(|| CmdError::Failed("bad list".into()))?;
    let max_override = src_num.level_overrides.iter().map(|(i, _)| usize::from(*i) + 1).max().unwrap_or(0);
    let count = abs.levels.len().max(max_override).max(usize::from(level) + 1).min(9);
    let mut levels: Vec<wordcraft_doc::numbering::Level> = (0..count)
        .map(|i| {
            let mut lv = s.doc.numbering.level(base_num, i as u8).cloned().unwrap_or_default();
            lv.style = None;
            lv
        })
        .collect();
    if let Some(lv) = levels.get_mut(usize::from(level.min(8))) {
        lv.start = value;
    }
    let multi_level_type = abs.multi_level_type.clone();
    let numbering = Arc::make_mut(&mut s.doc.numbering);
    let new_num = numbering.try_add_levels(None, levels)?;
    if let Some(abs_id) = numbering.num(new_num).map(|n| n.abstract_id)
        && let Some(new_abs) = numbering.abstracts.iter_mut().find(|a| a.id == abs_id)
    {
        new_abs.multi_level_type = multi_level_type;
    }
    Ok(new_num)
}

fn attach_list_to_para(para: &mut wordcraft_doc::Paragraph, was_listed: bool, num: u32, level: u8) {
    para.props.numbering = Some(NumRef { num, level });
    if !was_listed {
        super::format::drop_direct_indents(&mut para.props);
        if para.props.style.is_none() || para.props.style.as_deref() == Some("Normal") {
            para.props.style = Some("ListParagraph".into());
        }
    }
    para.touch();
}

pub(super) fn continue_numbering(s: &mut Session, _: &Value) -> CmdResult {
    let first = s.sel.ordered().0;
    let target_style = s.doc.para_at(&first).and_then(|p| p.props.style.as_deref());
    let prev = preceding_numbered_list(&s.doc, first.story, &first.path, target_style)
        .ok_or_else(|| CmdError::Failed("no previous numbered list".into()))?;
    let selected = crate::cmd::selected_paths(s);
    if selected.is_empty() {
        return sel_result(s);
    }
    let trailing_old = selected.last().and_then(|p| {
        let para = s.doc.para(first.story, p)?;
        let old = resolved_para_numbering(&s.doc, para)?;
        (old.num != prev.num && is_rebindable_numbered(&s.doc, para, old, prev, target_style)).then_some(old)
    });
    for path in &selected {
        let cur = resolved_numbering(&s.doc, first.story, path);
        let level = cur.map_or(0, |n| n.level);
        let para = s.doc.para_mut(first.story, path)?;
        attach_list_to_para(para, cur.is_some(), prev.num, level);
    }
    if let (Some(last_path), Some(old)) = (selected.last(), trailing_old) {
        rebind_following(s, first.story, last_path, old.num, prev.num, old.level)?;
    }
    sel_result(s)
}

pub(super) fn restart_numbering(s: &mut Session, _: &Value) -> CmdResult {
    let f = s.sel.focus.clone();
    let Some(n) = resolved_numbering(&s.doc, f.story, &f.path).filter(|n| is_numbered_level(&s.doc, *n)) else {
        return Err(CmdError::Failed("not in a numbered list".into()));
    };
    let start = s.doc.numbering.level(n.num, n.level).map_or(1, |l| l.start);
    let new = restart_at(s, n.num, n.level, start)?;
    let para = s.doc.para_mut(f.story, &f.path)?;
    para.props.numbering = Some(NumRef { num: new, level: n.level });
    para.touch();
    rebind_following(s, f.story, &f.path, n.num, new, n.level)?;
    sel_result(s)
}

pub(super) fn set_numbering_value(s: &mut Session, v: &Value) -> CmdResult {
    let cont = p::bool(v, "continue").unwrap_or(false);
    let explicit_value = p::u64(v, "value").map(|n| n.clamp(0, 100_000) as u32);
    if cont {
        let Some(value) = explicit_value else {
            return continue_numbering(s, v);
        };
        let first = s.sel.ordered().0;
        let target_style = s.doc.para_at(&first).and_then(|p| p.props.style.as_deref());
        let prev = preceding_numbered_list(&s.doc, first.story, &first.path, target_style)
            .ok_or_else(|| CmdError::Failed("no previous numbered list".into()))?;
        let selected = crate::cmd::selected_paths(s);
        if selected.is_empty() {
            return sel_result(s);
        }
        let cur = resolved_numbering(&s.doc, first.story, &first.path);
        let level = cur.map_or(0, |n| n.level);
        let trailing_old = selected
            .last()
            .and_then(|p| {
                let para = s.doc.para(first.story, p)?;
                let old = resolved_para_numbering(&s.doc, para)?;
                is_rebindable_numbered(&s.doc, para, old, prev, target_style).then_some(old)
            })
            .or(Some(NumRef { num: prev.num, level }));
        let new = restart_at(s, prev.num, level, value)?;
        for path in &selected {
            let c = resolved_numbering(&s.doc, first.story, path);
            let lv = c.map_or(0, |n| n.level);
            let para = s.doc.para_mut(first.story, path)?;
            attach_list_to_para(para, c.is_some(), new, lv);
        }
        if let (Some(last_path), Some(old)) = (selected.last(), trailing_old) {
            rebind_following(s, first.story, last_path, old.num, new, old.level)?;
        }
        return sel_result(s);
    }
    let value = explicit_value.unwrap_or(1);
    let first = s.sel.ordered().0;
    let f = s.sel.focus.clone();
    let selected = crate::cmd::selected_paths(s);
    if selected.is_empty() {
        return sel_result(s);
    }
    let active_num = resolved_numbering(&s.doc, first.story, &first.path)
        .filter(|n| is_numbered_level(&s.doc, *n))
        .or_else(|| resolved_numbering(&s.doc, f.story, &f.path).filter(|n| is_numbered_level(&s.doc, *n)));
    if let Some(n) = active_num {
        let new = restart_at(s, n.num, n.level, value)?;
        for path in &selected {
            let cur = resolved_numbering(&s.doc, first.story, path);
            let lv = cur.map_or(n.level, |c| c.level);
            let para = s.doc.para_mut(first.story, path)?;
            attach_list_to_para(para, cur.is_some(), new, lv);
        }
        if let Some(last_path) = selected.last() {
            rebind_following(s, first.story, last_path, n.num, new, n.level)?;
        }
        return sel_result(s);
    }
    let target_style = s.doc.para_at(&first).and_then(|p| p.props.style.as_deref());
    let prev =
        preceding_numbered_list(&s.doc, first.story, &first.path, target_style).ok_or_else(|| CmdError::Failed("not in a numbered list".into()))?;
    let first_level = resolved_numbering(&s.doc, first.story, &first.path).map_or(0, |n| n.level);
    let new = clone_list_starting_at(s, prev.num, first_level, value)?;
    for path in &selected {
        let cur = resolved_numbering(&s.doc, first.story, path);
        let lv = cur.map_or(0, |c| c.level);
        let para = s.doc.para_mut(first.story, path)?;
        attach_list_to_para(para, cur.is_some(), new, lv);
    }
    sel_result(s)
}

/// Manage Styles' list: paragraph, character, linked and table styles (a linked pair once, as
/// its paragraph half), sorted as recommended (priority, then name) or alphabetically.
pub fn manage_list(s: &Session, alphabetical: bool) -> Value {
    let sheet = &s.doc.styles;
    let links_back = |a: &Style, b: &str| sheet.get(b).is_some_and(|x| x.linked.as_deref() == Some(a.id.as_str()));
    let mut list: Vec<&Style> = sheet
        .styles
        .iter()
        .filter(|st| match st.kind {
            StyleKind::Numbering => false,
            // The character half of a linked pair is listed as the linked style.
            StyleKind::Character => {
                !st.linked.as_deref().is_some_and(|l| sheet.get(l).is_some_and(|x| x.kind == StyleKind::Paragraph) && links_back(st, l))
            }
            _ => true,
        })
        .collect();
    if alphabetical {
        list.sort_by_cached_key(|st| st.name.to_lowercase());
    } else {
        list.sort_by_cached_key(|st| (st.priority.unwrap_or(99), st.name.to_lowercase()));
    }
    Value::Array(
        list.into_iter()
            .map(|st| {
                let ty = match st.kind {
                    // Linked: its character half links back (or isn't in the document yet).
                    StyleKind::Paragraph
                        if st.linked.as_deref().is_some_and(|l| sheet.get(l).is_none_or(|x| x.kind == StyleKind::Character && links_back(st, l))) =>
                    {
                        "linked"
                    }
                    StyleKind::Paragraph => "paragraph",
                    StyleKind::Character => "character",
                    _ => "table",
                };
                json!({
                    "id": st.id,
                    "name": st.name,
                    "type": ty,
                    "builtIn": st.builtin || (st.kind == StyleKind::Table && crate::cmd::table_style::is_builtin_table_style(st)),
                    "inGallery": st.quick && !st.is_hidden() && st.kind != StyleKind::Table,
                    "hidden": st.is_hidden(),
                    "basedOn": st.based_on.as_deref().and_then(|b| sheet.get(b)).map(|b| b.name.clone()),
                    "priority": st.priority,
                    "format": own_format(st),
                })
            })
            .collect(),
    )
}

/// The formatting a style sets itself (not what it inherits), for its description.
fn own_format(st: &Style) -> Value {
    let mut f = serde_json::Map::new();
    let c = &st.chr;
    if let Some(x) = &c.font {
        f.insert("font".into(), json!(x));
    }
    if let Some(x) = c.size {
        f.insert("size".into(), json!(x));
    }
    for (k, v) in [("bold", c.bold), ("italic", c.italic), ("caps", c.caps), ("smallCaps", c.small_caps)] {
        if let Some(b) = v {
            f.insert(k.into(), json!(b));
        }
    }
    if let Some(wordcraft_doc::TextColor::Rgb(rgb)) = c.color {
        f.insert("color".into(), json!(rgb.hex()));
    }
    let pp = &st.para;
    if let Some(a) = pp.align {
        f.insert("align".into(), json!(a));
    }
    if let Some(x) = pp.space_before {
        f.insert("spaceBefore".into(), json!(x));
    }
    if let Some(x) = pp.space_after {
        f.insert("spaceAfter".into(), json!(x));
    }
    if let Some(x) = pp.indent_left {
        f.insert("indentLeft".into(), json!(x));
    }
    if let Some(LineSpacing::Multiple(m)) = pp.line_spacing {
        f.insert("lineSpacing".into(), json!(m));
    }
    Value::Object(f)
}

/// Style edits re-lay out every paragraph: the layout cache is keyed on the style sheet, so
/// nothing needs touching here (kept as the one place to hook style-change side effects).
pub fn touch_all(s: &mut Session) {
    s.dirty = true;
}

/// Which Home › Paragraph list buttons show as on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListButtons {
    pub bullets: bool,
    pub numbering: bool,
    pub multilevel: bool,
}

/// The list buttons for a paragraph with resolved `numbering` (the ribbon passes the paragraph
/// props it already resolved). The paragraph's own level decides Bullets (a bulleted level) or
/// Numbering (a numbered one); Multilevel is on too when the list numbers its levels together:
/// some level's label shows another level's number (`1.1.`) or uses legal numbering.
pub fn list_buttons(doc: &wordcraft_doc::Document, numbering: Option<NumRef>) -> ListButtons {
    let Some(n) = numbering.filter(|n| n.num != 0) else { return ListButtons::default() };
    let Some(level) = doc.numbering.level(n.num, n.level) else { return ListButtons::default() };
    let bullets = level.format == wordcraft_doc::section::NumFormat::Bullet;
    let joined = |i: u8| {
        doc.numbering.level(n.num, i).is_some_and(|l| {
            let own = u32::from(i) + 1;
            l.legal || l.text.split('%').skip(1).filter_map(|t| t.chars().next()?.to_digit(10)).any(|k| k != own)
        })
    };
    let multilevel = (0..9u8).any(joined);
    ListButtons { bullets, numbering: !bullets, multilevel }
}
