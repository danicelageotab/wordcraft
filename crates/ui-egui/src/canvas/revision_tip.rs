//! The hover tip on a tracked change (#7887): what kind of change it is, who made it and when;
//! and the change the context menu offers to accept or reject.

use super::{DocLayout, Pos, WordApp};
use wordcraft_doc::Paragraph;
use wordcraft_doc::props::CharProps;
use wordcraft_engine::Session;
use wordcraft_layout::display::MarkupOptions;

/// What kind of tracked change the page marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Inserted,
    Deleted,
    MovedTo,
    MovedFrom,
    Formatted,
}

impl Kind {
    /// The tip's first line.
    fn tip(self) -> &'static str {
        match self {
            Kind::Inserted => tl!("Inserted"),
            Kind::Deleted => tl!("Deleted"),
            Kind::MovedTo => tl!("Moved to"),
            Kind::MovedFrom => tl!("Moved from"),
            Kind::Formatted => tl!("Formatted"),
        }
    }
}

/// The tracked change a context menu offers to accept or reject: its kind (none for a selection,
/// which may hold several), and where the caret goes first so that Accept or Reject at the caret
/// resolves that change alone (none: act on the selection as it is).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContextChange {
    pub kind: Option<Kind>,
    pub at: Option<Pos>,
}

impl ContextChange {
    /// The Accept and Reject rows' labels, named for the kind of change.
    pub(crate) fn labels(&self) -> (&'static str, &'static str) {
        match self.kind {
            Some(Kind::Inserted) => (tl!("Accept Insertion"), tl!("Reject Insertion")),
            Some(Kind::Deleted) => (tl!("Accept Deletion"), tl!("Reject Deletion")),
            Some(Kind::MovedTo | Kind::MovedFrom) => (tl!("Accept Move"), tl!("Reject Move")),
            Some(Kind::Formatted) => (tl!("Accept Formatting Change"), tl!("Reject Formatting Change")),
            None => (tl!("Accept Change"), tl!("Reject Change")),
        }
    }
}

/// The shown change under the point: its revision, its kind, the character hit and whether the
/// change is that character's own (else it is its paragraph's formatting).
struct Hit {
    rev: u32,
    kind: Kind,
    char_at: usize,
    own: bool,
}

/// The tracked change under the pointer at (x, y) on `page`, where `pos` is the caret position
/// the point hits. Only changes the page marks count: none with markup hidden, insertions,
/// deletions and moves while Show Markup shows them, formatting changes while it shows
/// formatting. As with a link, the point must be on a character, not beside, above or below it:
/// on the changed character itself, or anywhere in the text of a paragraph whose own formatting
/// changed (its alignment, indents…) when the character has no change of its own.
fn change_under(session: &Session, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<Hit> {
    if !session.view.markup.shows_revisions() {
        return None;
    }
    let markup = &session.prefs.markup;
    let doc = &session.doc;
    let para = doc.para_at(pos)?;
    let para_change = para_change(para, markup);
    let at = wordcraft_geom::Point::new(x, y);
    // The caret falls between characters: the one under the point is on either side of it.
    [(pos.off, para.next_boundary(pos.off)), (para.prev_boundary(pos.off), pos.off)].into_iter().filter(|(a, b)| a < b).find_map(|(a, b)| {
        let (rev, kind, own) = match change_of(para.props_of_char(a), markup, |i| doc.move_name(Some(i)).is_some()) {
            Some((rev, kind)) => (rev, kind, true),
            None => para_change.map(|(rev, kind)| (rev, kind, false))?,
        };
        let (from, to) = (Pos { off: a, ..pos.clone() }, Pos { off: b, ..pos.clone() });
        let hit = layout.selection_rects(doc, &from, &to, page).into_iter().any(|(pi, r)| pi == page && r.contains(at));
        hit.then_some(Hit { rev, kind, char_at: a, own })
    })
}

/// The tip for the tracked change under the point (see [`change_under`]): its kind, its author
/// and its time, a line each.
pub(super) fn revision_under(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<String> {
    let hit = change_under(&app.session, layout, page, x, y, pos)?;
    let rev = app.session.doc.revisions.get(usize::try_from(hit.rev).ok()?)?;
    Some(tip(hit.kind.tip(), &rev.author, &crate::local_time::revision_time(rev)))
}

/// The change a right click at (x, y) on `page` offers to accept or reject, `pos` being where the
/// click put the caret: the one the page marks there (see [`change_under`]). Its caret goes where
/// Accept or Reject at the caret resolves exactly it: for a character's own change the end of
/// the character's run, which no earlier tracked run touches (at the caret alone, the first half
/// of a replacement's insertion would resolve its deletion); for a paragraph's formatting, a place
/// in the paragraph no tracked text touches.
pub(crate) fn menu_change_at(session: &Session, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<ContextChange> {
    let hit = change_under(session, layout, page, x, y, pos)?;
    let para = session.doc.para_at(pos)?;
    let off = if hit.own { para.run_ranges().find(|(r, _)| r.contains(&hit.char_at))?.0.end } else { untracked_offset(para, &session.prefs.markup)? };
    Some(ContextChange { kind: Some(hit.kind), at: Some(Pos { off, ..pos.clone() }) })
}

/// The change a context menu opened from the keyboard offers: with a selection, Accept or Reject
/// Change for it when it holds a change the page marks; at the caret, the change Accept or Reject
/// resolves there (the first tracked run the caret touches, else a tracked paragraph mark right
/// after it, else the paragraph's own formatting), when the page marks it.
pub(crate) fn menu_change_at_caret(session: &Session) -> Option<ContextChange> {
    if !session.view.markup.shows_revisions() {
        return None;
    }
    let markup = &session.prefs.markup;
    let doc = &session.doc;
    let is_move = |i| doc.move_name(Some(i)).is_some();
    if !session.sel.is_collapsed() {
        return selection_has_change(session).then_some(ContextChange { kind: None, at: None });
    }
    let at = &session.sel.focus;
    let para = doc.para_at(at)?;
    let kind = match para.run_ranges().find(|(r, c)| r.start <= at.off && at.off <= r.end && tracked_shown(c, markup)) {
        Some((_, c)) => change_of(c, markup, is_move)?.1,
        None if at.off == para.len() && tracked_shown(&para.mark, markup) => change_of(&para.mark, markup, is_move)?.1,
        None => para_change(para, markup)?.1,
    };
    Some(ContextChange { kind: Some(kind), at: None })
}

/// Whether the selection holds a change the page marks: tracked text in it, or a paragraph in it
/// whose own formatting changed while the markup shows formatting.
pub(crate) fn selection_has_change(session: &Session) -> bool {
    if !session.view.markup.shows_revisions() {
        return false;
    }
    let markup = &session.prefs.markup;
    let doc = &session.doc;
    let (a, b) = session.sel.ordered();
    doc.paths_between(&a, &b).iter().any(|path| {
        let Some(para) = doc.para(a.story, path) else { return false };
        let from = if *path == a.path { a.off } else { 0 };
        let to = if *path == b.path { b.off } else { para.len() };
        para_change(para, markup).is_some()
            || para.run_ranges().any(|(r, c)| r.start < to && from < r.end && change_of(c, markup, |i| doc.move_name(Some(i)).is_some()).is_some())
    })
}

/// Text the review commands count as a tracked change under the active Show Markup filter.
fn tracked_shown(c: &CharProps, markup: &MarkupOptions) -> bool {
    (markup.insertions_deletions && (c.ins.is_some() || c.del.is_some())) || (markup.formatting && c.fmt_change.is_some())
}

/// A caret place in `para` that no shown tracked run touches and that is not its end (a caret there
/// would resolve a tracked paragraph mark first): where Accept or Reject at the caret resolves
/// the paragraph's own formatting.
fn untracked_offset(para: &Paragraph, markup: &MarkupOptions) -> Option<usize> {
    let touched = |off: usize| para.run_ranges().any(|(r, c)| tracked_shown(c, markup) && r.start <= off && off <= r.end);
    // A free place lies in an untracked run: at its start, or anywhere inside it when its start
    // touches the tracked run before it.
    para.run_ranges()
        .filter(|(_, c)| !tracked_shown(c, markup))
        .flat_map(|(r, _)| [r.start, para.next_boundary(r.start)])
        .find(|&off| off < para.len() && !touched(off))
}

/// The paragraph's own formatting change, when the markup shows formatting.
fn para_change(para: &Paragraph, markup: &MarkupOptions) -> Option<(u32, Kind)> {
    para.props.fmt_change.as_ref().filter(|_| markup.formatting).map(|c| (c.rev, Kind::Formatted))
}

/// The revision a character's marks point to and what kind of change it is, when the markup
/// shown marks it. A deletion lies over an insertion it removes (inserted, then deleted by
/// someone else): the deletion is the change the page shows.
fn change_of(props: &CharProps, markup: &MarkupOptions, is_move: impl Fn(u32) -> bool) -> Option<(u32, Kind)> {
    if markup.insertions_deletions {
        if let Some(i) = props.del {
            return Some((i, if is_move(i) { Kind::MovedFrom } else { Kind::Deleted }));
        }
        if let Some(i) = props.ins {
            return Some((i, if is_move(i) { Kind::MovedTo } else { Kind::Inserted }));
        }
    }
    props.fmt_change.as_ref().filter(|_| markup.formatting).map(|c| (c.rev, Kind::Formatted))
}

/// The tip's lines: the change's kind, its author (or "Author" when the file names none, as the
/// balloons do) and its time, left out when the file gives none.
fn tip(kind: &str, author: &str, when: &str) -> String {
    let author = if author.trim().is_empty() { tl!("Author") } else { author };
    let mut lines = vec![kind, author];
    if !when.is_empty() {
        lines.push(when);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::props::PropChange;

    /// A deletion over an insertion is the change shown; formatting counts only while the markup
    /// shows formatting, and insertions and deletions only while they show them.
    #[test]
    fn the_shown_markup_picks_the_change() {
        let all = MarkupOptions { insertions_deletions: true, formatting: true, ..Default::default() };
        let no_move = |_| false;
        let both = CharProps { ins: Some(0), del: Some(1), ..Default::default() };
        assert_eq!(change_of(&both, &all, no_move), Some((1, Kind::Deleted)));
        assert_eq!(change_of(&both, &all, |i| i == 1), Some((1, Kind::MovedFrom)));
        let inserted = CharProps { ins: Some(2), ..Default::default() };
        assert_eq!(change_of(&inserted, &all, no_move), Some((2, Kind::Inserted)));
        assert_eq!(change_of(&inserted, &all, |_| true), Some((2, Kind::MovedTo)));
        let formatted = CharProps { fmt_change: PropChange::boxed(3, CharProps::default()), ..Default::default() };
        assert_eq!(change_of(&formatted, &all, no_move), Some((3, Kind::Formatted)));
        assert_eq!(change_of(&formatted, &MarkupOptions { formatting: false, ..all.clone() }, no_move), None);
        assert_eq!(change_of(&inserted, &MarkupOptions { insertions_deletions: false, ..all.clone() }, no_move), None);
        assert_eq!(change_of(&CharProps::default(), &all, no_move), None);
    }

    /// The tip's lines; an unnamed author reads "Author", and a missing time is left out.
    #[test]
    fn the_tip_names_kind_author_and_time() {
        assert_eq!(tip("Inserted", "Ada", "2026-11-20 14:05"), "Inserted\nAda\n2026-11-20 14:05");
        assert_eq!(tip("Deleted", " ", ""), "Deleted\nAuthor");
    }

    /// The caret place that resolves a paragraph's own formatting touches no tracked run and is
    /// not the paragraph's end, wherever the tracked text lies; a paragraph with no such place
    /// has none.
    #[test]
    fn the_paragraph_formatting_place_touches_no_tracked_text() {
        let ins = CharProps { ins: Some(0), ..Default::default() };
        let plain = CharProps::default();
        let cases: [&[(&str, &CharProps)]; 6] = [
            &[("ab", &plain)],
            &[("ab", &ins), ("cd", &plain)],
            &[("ab", &plain), ("cd", &ins)],
            &[("a", &ins), ("b", &plain), ("c", &ins), ("def", &plain)],
            &[("ab", &ins), ("c", &plain), ("d", &ins)],
            &[("ab", &ins)],
        ];
        for (i, runs) in cases.iter().enumerate() {
            let mut para = Paragraph::new();
            for (text, props) in *runs {
                para.insert_text(para.len(), text, props).unwrap();
            }
            let markup = MarkupOptions::default();
            let touched = |off: usize| para.run_ranges().any(|(r, c)| tracked_shown(c, &markup) && r.start <= off && off <= r.end);
            let any = (0..para.len()).any(|off| !touched(off));
            match untracked_offset(&para, &markup) {
                Some(off) => assert!(!touched(off) && off < para.len(), "case {i}: {off} touches tracked text"),
                None => assert!(!any, "case {i}: a free place was missed"),
            }
        }
    }
}
