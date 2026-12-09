//! Define New Number Format (Home › Paragraph › Numbering): the number style, format template,
//! font formatting (in the app's Font dialog) and alignment, with a live preview. It ends in one
//! command, `para.defineNumber`, so agents get the same result without the dialog.

use craft::behavior::Mixed;
use craft::ui::buttons::Button;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, clicked};
use craft::ui::dialog::DialogId;
use craft::ui::display::Picture;
use craft::ui::display::PictureSize;
use craft::ui::form::Field;
use craft::ui::layout_components::Row;
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::primitives::{ContentPainterCx, TextureCache};
use craft::ui::runtime::env::Label;
use craft::ui::text::TextField;
use egui::{Color32, Rect, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::numbering::custom_format_label;
use wordcraft_doc::props::{Align, CharProps, TextColor, Underline};
use wordcraft_doc::section::NumFormat;

use super::dialogs_bullet::ALIGNMENTS;
use super::font::{FontRequest, ListFontSpec};
use super::host::{Asks, ChildAnswer, WordForm, captioned, open_form};
use crate::WordApp;

/// Number styles offered in Define New Number Format: OOXML name, optional Word 2010 custom
/// pattern (`w:format`) written with that name as its fallback, and sample label.
pub const NUMBER_STYLES: [(&str, Option<&str>, &str); 11] = [
    ("decimal", None, "1, 2, 3, …"),
    ("lowerLetter", None, "a, b, c, …"),
    ("upperLetter", None, "A, B, C, …"),
    ("lowerRoman", None, "i, ii, iii, …"),
    ("upperRoman", None, "I, II, III, …"),
    ("decimalZero", None, "01, 02, 03, …"),
    ("decimal", Some("001, 002, 003, ..."), "001, 002, 003, …"),
    ("decimal", Some("0001, 0002, 0003, ..."), "0001, 0002, 0003, …"),
    ("decimal", Some("00001, 00002, 00003, ..."), "00001, 00002, 00003, …"),
    ("ordinal", None, "1st, 2nd, 3rd, …"),
    ("cardinalText", None, "One, Two, Three, …"),
];

const PREVIEW_W: f32 = 340.0;
const PREVIEW_H: f32 = 17.0 * 7.0 + 10.0;

mod opt_underline {
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;
    use wordcraft_doc::props::Underline;

    pub fn serialize<S: Serializer>(val: &Option<Underline>, s: S) -> Result<S::Ok, S::Error> {
        match val {
            Some(u) => s.serialize_str(u.ooxml()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Underline>, D::Error> {
        match Option::<Value>::deserialize(d)? {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(if b { Underline::Single } else { Underline::None })),
            Some(Value::String(s)) => Ok(Some(Underline::from_ooxml(&s))),
            Some(_) => Err(serde::de::Error::custom("underline must be a boolean, style name or null")),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct NumberFontState {
    font: Option<String>,
    size: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<Underline>,
    strike: Option<bool>,
    color: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DefineNumberForm {
    /// OOXML numbering format (`decimal`, `upperRoman`, `lowerLetter`, …).
    pub format: String,
    /// Optional Word 2010 custom number pattern (`w:format`, e.g. `0001, 0002, 0003, ...`).
    pub custom_format: Option<String>,
    /// Number format template (e.g. `%1.`, `%1)`, `(%1)`).
    pub text: String,
    pub font: Option<String>,
    /// The number's size override in points; `None` = inherit / unchanged.
    pub size: Option<String>,
    /// Bold override; `None` = inherit / unchanged.
    pub bold: Option<bool>,
    /// Italic override; `None` = inherit / unchanged.
    pub italic: Option<bool>,
    /// Underline override (preserves exact OOXML variant); `None` = inherit / unchanged.
    #[serde(with = "opt_underline")]
    pub underline: Option<Underline>,
    /// Strikethrough override; `None` = inherit / unchanged.
    pub strike: Option<bool>,
    /// `RRGGBB` or `auto`; `None` = inherit / unchanged.
    pub color: Option<String>,
    /// `left`, `center` or `right`.
    pub align: String,
    /// 1-based level number (`1..=9`) used for preview placeholder expansion.
    #[serde(skip)]
    level_slot: u8,
    /// Opening font state so unchanged fields are omitted from `para.defineNumber` params.
    #[serde(skip)]
    initial_font: Option<NumberFontState>,
    /// Opening format/customFormat so a direct `format` edit clears a carried custom pattern,
    /// while font/alignment-only edits preserve it.
    #[serde(skip)]
    initial_format: Option<String>,
    #[serde(skip)]
    initial_custom_format: Option<Option<String>>,
}

impl DefineNumberForm {
    /// Starts from the active/focus paragraph's numbered level (its style, template, font
    /// formatting and alignment), or a plain `1.` when it has none.
    pub fn new(app: &WordApp) -> DefineNumberForm {
        let doc = &app.session.doc;
        let current = app
            .session
            .list_label_selection()
            .and_then(|ll| doc.numbering.level(ll.num, ll.level).map(|l| (ll.level, l)))
            .or_else(|| {
                doc.para_at(&app.session.sel.focus)
                    .and_then(|p| doc.styles.resolve_para(&p.props).numbering)
                    .filter(|n| n.num != 0)
                    .and_then(|n| doc.numbering.level(n.num, n.level).map(|l| (n.level, l)))
            })
            .filter(|(_, l)| l.is_numbered());
        match current {
            Some((lvl, l)) => {
                let format = l.format.ooxml().to_string();
                let custom_format = l.custom_format.clone();
                let mut form = DefineNumberForm {
                    format: format.clone(),
                    custom_format: custom_format.clone(),
                    text: l.text.clone(),
                    font: l.chr.font.clone(),
                    size: l.chr.size.map(|s| s.to_string()),
                    bold: l.chr.bold,
                    italic: l.chr.italic,
                    underline: l.chr.underline,
                    strike: l.chr.strike,
                    color: l.chr.color.map(|c| match c {
                        TextColor::Rgb(rgb) => rgb.hex(),
                        TextColor::Auto => "auto".into(),
                    }),
                    align: match l.align {
                        Align::Center => "center",
                        Align::Right => "right",
                        _ => "left",
                    }
                    .into(),
                    level_slot: lvl.saturating_add(1).clamp(1, 9),
                    initial_font: None,
                    initial_format: Some(format),
                    initial_custom_format: Some(custom_format),
                };
                form.initial_font = Some(form.font_state());
                form
            }
            None => DefineNumberForm::plain(),
        }
    }

    /// Plain `1.` in the text's own formatting, left aligned.
    pub fn plain() -> DefineNumberForm {
        DefineNumberForm {
            format: "decimal".into(),
            custom_format: None,
            text: "%1.".into(),
            font: None,
            size: None,
            bold: None,
            italic: None,
            underline: None,
            strike: None,
            color: None,
            align: "left".into(),
            level_slot: 1,
            initial_font: Some(NumberFontState::default()),
            initial_format: Some("decimal".into()),
            initial_custom_format: Some(None),
        }
    }

    fn font_state(&self) -> NumberFontState {
        NumberFontState {
            font: self.font.clone(),
            size: self.size.clone(),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            color: self.color.clone(),
        }
    }

    /// The number's formatting as the preview draws it, at [`Self::preview_pt`].
    pub fn chr(&self) -> CharProps {
        CharProps {
            size: Some(self.preview_pt()),
            font: self.font.as_deref().filter(|s| !s.is_empty()).map(str::to_string),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            color: self.color.as_deref().and_then(wordcraft_doc::Rgb::parse).map(TextColor::Rgb),
            ..Default::default()
        }
    }

    /// The number's size in the preview, in points: its own size, or 11 pt when unset, clamped to
    /// what the preview's rows can show (4–20 pt).
    pub fn preview_pt(&self) -> f32 {
        let pt = self
            .size
            .as_deref()
            .map(str::trim)
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|pt| pt.is_finite() && (1.0..=1638.0).contains(pt))
            .unwrap_or(11.0);
        pt.clamp(4.0, 20.0)
    }

    /// Effective custom pattern for preview and `para.defineNumber` params: omitted when `format`
    /// was changed directly without also updating `custom_format`, matching `para.defineNumber`.
    fn effective_custom_format(&self) -> Option<&str> {
        let format_changed_alone = self.initial_format.as_deref().is_some_and(|i| i != self.format)
            && self.initial_custom_format.as_ref().is_some_and(|i| i == &self.custom_format);
        if format_changed_alone { None } else { self.custom_format.as_deref().filter(|s| !s.is_empty()) }
    }

    /// Sample label string for 1-based item `n`.
    pub fn sample_label(&self, n: u32) -> String {
        let fmt = NumFormat::from_ooxml(&self.format);
        let formatted = custom_format_label(self.effective_custom_format(), fmt, n);
        let token = format!("%{}", self.level_slot.max(1));
        if self.text.contains(&token) {
            self.text.replace(&token, &formatted)
        } else if self.text.contains("%1") {
            self.text.replace("%1", &formatted)
        } else {
            self.text.clone()
        }
    }

    /// The `para.defineNumber` params this form stands for. Font fields are emitted only when
    /// explicitly set or changed from opening, preserving inherited `None` properties and exact
    /// underline variants on untouched fields.
    pub fn params(&self) -> Value {
        let mut v = json!({
            "format": if self.format.is_empty() { "decimal" } else { self.format.as_str() },
            "text": self.text,
            "align": if self.align.is_empty() { "left" } else { self.align.as_str() },
        });
        if let Some(cf) = self.effective_custom_format() {
            v["customFormat"] = json!(cf);
        }
        let init = self.initial_font.as_ref();
        if init.map_or(self.font.is_some(), |i| self.font != i.font) {
            v["font"] = match self.font.as_deref().map(str::trim) {
                Some(f) if !f.is_empty() => json!(f),
                _ => Value::Null,
            };
        }
        if init.map_or(self.size.is_some(), |i| self.size != i.size) {
            v["size"] = match self.size.as_deref().map(str::trim) {
                Some(sz) if !sz.is_empty() => match sz.parse::<f64>() {
                    Ok(pt) if pt.is_finite() => json!(pt),
                    _ => json!(sz),
                },
                _ => Value::Null,
            };
        }
        if init.map_or(self.bold.is_some(), |i| self.bold != i.bold) {
            v["bold"] = self.bold.map_or(Value::Null, |b| json!(b));
        }
        if init.map_or(self.italic.is_some(), |i| self.italic != i.italic) {
            v["italic"] = self.italic.map_or(Value::Null, |b| json!(b));
        }
        if init.map_or(self.underline.is_some(), |i| self.underline != i.underline) {
            v["underline"] = self.underline.map_or(Value::Null, |u| json!(u.ooxml()));
        }
        if init.map_or(self.strike.is_some(), |i| self.strike != i.strike) {
            v["strike"] = self.strike.map_or(Value::Null, |b| json!(b));
        }
        if init.map_or(self.color.is_some(), |i| self.color != i.color) {
            v["color"] = match self.color.as_deref().map(str::trim) {
                Some(c) if !c.is_empty() => json!(c),
                _ => Value::Null,
            };
        }
        v
    }

    fn font_spec(&self) -> ListFontSpec {
        ListFontSpec {
            font: self.font.clone(),
            size: self.size.clone(),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline.map(|u| u != Underline::None),
            strike: self.strike,
            color: self.color.clone(),
        }
    }

    fn preview(&self) -> Picture<'static> {
        let samples = [self.sample_label(1), self.sample_label(2), self.sample_label(3)];
        let (align, preview_pt, chr) = (self.align.clone(), self.preview_pt(), self.chr());
        Picture::painter(
            Label::from(tl!("Preview")),
            ThumbAspect::new(PREVIEW_W as u16, PREVIEW_H as u16),
            move |cx: &ContentPainterCx, rect: Rect| {
                let k = rect.height() / PREVIEW_H;
                let row = 17.0 * k;
                let mut shapes = vec![
                    egui::Shape::rect_filled(rect, 2.0, Color32::WHITE),
                    egui::Shape::rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::from_gray(160)), egui::StrokeKind::Inside),
                ];
                let scale = (rect.width() - 16.0) / 324.0;
                let left = rect.left() + 8.0;
                let (aligned_at, text_at) = (left + 18.0 * scale, left + 48.0 * scale);
                let bar = |shapes: &mut Vec<egui::Shape>, y: f32, from: f32, gray: u8| {
                    let r = Rect::from_min_max(pos2(from, y - 2.0), pos2(rect.right() - 8.0, y + 2.0));
                    shapes.push(egui::Shape::rect_filled(r, 1.0, Color32::from_gray(gray)));
                };
                let glyph_h = preview_pt * scale / 0.7;
                let sized = CharProps { size: Some(preview_pt * scale), ..chr.clone() };
                let ppp = cx.pixels_per_point();
                let mut placed = Vec::new();
                for i in 0..7 {
                    let y = rect.top() + 5.0 * k + row * i as f32 + row / 2.0;
                    if !(2..5).contains(&i) {
                        bar(&mut shapes, y, left, 205);
                        continue;
                    }
                    let sample = &samples[i - 2];
                    let glyph_w = (sample.chars().count().max(1) as f32 * preview_pt * scale * 0.75).max(glyph_h);
                    let x = match align.as_str() {
                        "center" => aligned_at - glyph_w / 2.0,
                        "right" => aligned_at - glyph_w,
                        _ => aligned_at,
                    };
                    let r = Rect::from_min_size(pos2(x, y - glyph_h / 2.0), vec2(glyph_w, glyph_h));
                    placed.push((sample.clone(), glyph_w, r));
                    bar(&mut shapes, y, text_at.max(r.right() + 2.0), 120);
                }
                cx.data_shapes(shapes);
                let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                for (sample, glyph_w, r) in placed {
                    let key = format!("number-glyph:{sample}:{sized:?}:{glyph_w}:{glyph_h}:{ppp}");
                    let tex = TextureCache::texture(cx.painter.ctx(), key, || {
                        crate::previews::glyph_image(&sample, &sized, (glyph_w, glyph_h, ppp), false)
                            .unwrap_or_else(|| egui::ColorImage::new([1, 1], vec![Color32::TRANSPARENT]))
                    });
                    cx.picture(tex, r, full, 0.0);
                }
            },
        )
        .extent(PictureSize::Sample(ThumbSize::Large))
    }
}

impl WordForm for DefineNumberForm {
    fn key(&self) -> &'static str {
        "defineNumber"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Define New Number Format"))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let style_entries: Vec<Entry<usize>> = NUMBER_STYLES.iter().enumerate().map(|(i, (_, _, n))| Entry::new(i, Label::from(tl!(n)))).collect();
        let current_fmt = if self.format.is_empty() { "decimal" } else { self.format.as_str() };
        let current_custom = self.effective_custom_format();
        let current_idx = NUMBER_STYLES
            .iter()
            .position(|(k, c, _)| *k == current_fmt && *c == current_custom)
            .or_else(|| current_custom.and_then(|cf| NUMBER_STYLES.iter().position(|(_, c, _)| *c == Some(cf))))
            .or_else(|| current_custom.is_none().then(|| NUMBER_STYLES.iter().position(|(k, c, _)| *k == current_fmt && c.is_none())).flatten());
        let style_label = Label::from(tl!("Number style:"));
        let chosen = Field::new(style_label.clone())
            .show(ui, |ui, _| {
                let value = current_idx.map_or(Mixed::Mixed, Mixed::Same);
                Select::new(style_label.clone(), Bind::given(value), &style_entries).show(ui).value().copied()
            })
            .inner
            .flatten();
        if let Some((fmt, custom, _)) = chosen.and_then(|i| NUMBER_STYLES.get(i)) {
            self.format = (*fmt).to_string();
            self.custom_format = custom.map(str::to_string);
            self.initial_format = Some(self.format.clone());
            self.initial_custom_format = Some(self.custom_format.clone());
        }
        let fmt_label = Label::from(tl!("Number format:"));
        Row::new().show(ui, |ui, _| {
            Field::new(fmt_label.clone()).show(ui, |ui, _| {
                TextField::new(fmt_label.clone(), Bind::bound(&mut self.text)).show(ui);
            });
            if clicked(&Button::new(Label::from(tl!("Font…"))).show(ui)) {
                asks.push(Asks::Font(FontRequest::list_label(self.font_spec())));
            }
        });

        let align_entries: Vec<Entry<String>> = ALIGNMENTS.iter().map(|(k, n)| Entry::new((*k).to_string(), Label::from(tl!(n)))).collect();
        let current_align = if self.align.is_empty() { "left".to_string() } else { self.align.clone() };
        let group = captioned(ui, Label::from(tl!("Alignment:")), |name, ui| {
            RadioGroup::new(name, Bind::given(current_align.clone())).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    for e in &align_entries {
                        if let (Some(id), label) = (e.value(), e.label()) {
                            Radio::new(id.clone()).label(label.clone()).show(ui);
                        }
                    }
                });
            })
        });
        if let Some(a) = group.and_then(|g| g.output.value().cloned()) {
            self.align = a;
        }
        captioned(ui, Label::from(tl!("Preview")), |_, ui| {
            self.preview().show(ui);
        });
        !self.text.trim().is_empty()
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("para.defineNumber".into(), self.params())]
    }

    fn answer(&mut self, answer: ChildAnswer) {
        if let ChildAnswer::Font(font) = answer {
            if let Some(name) = font.bullet_font() {
                self.font = (!name.is_empty()).then_some(name);
            }
            if font.changed_prop("size") {
                self.size = font.size.map(|s| s.to_string());
            }
            if font.changed_prop("bold") {
                self.bold = Some(font.bold);
            }
            if font.changed_prop("italic") {
                self.italic = Some(font.italic);
            }
            if font.changed_prop("underline") {
                self.underline = Some(if font.underline { Underline::Single } else { Underline::None });
            }
            if font.changed_prop("strike") {
                self.strike = Some(font.strike);
            }
            if font.changed_prop("color") {
                let c = font.color.trim();
                self.color = (!c.is_empty()).then(|| c.to_string());
            }
        }
    }
}

/// Opens Define New Number Format (name `defineNumber`) on the caret paragraph's list number.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let form = DefineNumberForm::new(app);
    Some(open_form(app, parent, form))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::host::FormHost;
    use crate::dialogs::host::testing::{confirm, harness};
    use wordcraft_engine::Session;

    fn app_with_numbered() -> WordApp {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
        a.run("select.all", json!({})).unwrap();
        a.run("para.numbering", json!({})).unwrap();
        a.run("caret.set", json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();
        a
    }

    fn level_at(app: &WordApp, i: usize) -> wordcraft_doc::numbering::Level {
        let doc = &app.session.doc;
        let n = doc.para_at(&wordcraft_doc::Pos::body(i, 0)).unwrap().props.numbering.unwrap();
        doc.numbering.level(n.num, n.level).unwrap().clone()
    }

    fn set(h: &mut egui_kittest::Harness<'static, WordApp>, id: DialogId, field: &str, value: Value) {
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, field, value).unwrap();
    }

    #[test]
    fn ok_defines_the_formatted_number_on_the_whole_list() {
        let app = app_with_numbered();
        let num_before = app.session.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;
        let mut h = harness(app);
        h.run_steps(3);
        let id = crate::dialogs::open(h.state_mut(), "defineNumber", &json!({})).unwrap();
        h.run_steps(2);
        set(&mut h, id, "format", json!("upperRoman"));
        set(&mut h, id, "text", json!("%1)"));
        set(&mut h, id, "bold", json!(true));
        set(&mut h, id, "italic", json!(true));
        set(&mut h, id, "underline", json!(true));
        set(&mut h, id, "color", json!("C00000"));
        set(&mut h, id, "size", json!("14"));
        set(&mut h, id, "align", json!("right"));
        confirm(&mut h, id);
        assert!(h.state().dialog_host.get_by_id::<FormHost<DefineNumberForm>>(id).is_none(), "closed on OK");
        let n0 = h.state().session.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().props.numbering.unwrap();
        let n1 = h.state().session.doc.para_at(&wordcraft_doc::Pos::body(1, 0)).unwrap().props.numbering.unwrap();
        assert_eq!((n0.num, n1.num), (num_before, num_before), "list stays contiguous");
        let lv = level_at(h.state(), 0);
        assert_eq!(lv.format, NumFormat::UpperRoman);
        assert_eq!(lv.text, "%1)");
        assert_eq!(lv.align, Align::Right);
        assert_eq!((lv.chr.bold, lv.chr.italic, lv.chr.underline, lv.chr.size), (Some(true), Some(true), Some(Underline::Single), Some(14.0)));
        assert_eq!(lv.chr.color, TextColor::parse("C00000"));
    }

    #[test]
    fn style_only_edit_preserves_inherited_font_and_double_underline() {
        let mut app = app_with_numbered();
        app.run("para.defineNumber", json!({"underline": "double"})).unwrap();
        let mut form = DefineNumberForm::new(&app);
        form.format = "upperRoman".into();
        form.align = "right".into();
        let params = form.params();
        let obj = params.as_object().unwrap();
        for key in ["font", "size", "bold", "italic", "underline", "strike", "color"] {
            assert!(!obj.contains_key(key), "unchanged font field `{key}` must not be emitted: {params}");
        }
        app.run("para.defineNumber", params).unwrap();
        let lv = level_at(&app, 0);
        assert_eq!(lv.format, NumFormat::UpperRoman);
        assert_eq!(lv.align, Align::Right);
        assert_eq!(lv.chr.bold, None);
        assert_eq!(lv.chr.italic, None);
        assert_eq!(lv.chr.color, None);
        assert_eq!(lv.chr.underline, Some(Underline::Double));
    }

    #[test]
    fn font_dialog_answer_emits_only_edited_fields_and_allows_null_reset() {
        let mut app = app_with_numbered();
        app.run("para.defineNumber", json!({"underline": "double", "size": 14})).unwrap();
        let mut form = DefineNumberForm::new(&app);
        let mut font_form = FontRequest::list_label(form.font_spec()).into_form(&mut app);
        font_form.color = "C00000".into();
        font_form.size = None;
        form.answer(ChildAnswer::Font(Box::new(font_form)));
        let params = form.params();
        let obj = params.as_object().unwrap();
        assert_eq!(obj.get("color"), Some(&json!("C00000")));
        assert_eq!(obj.get("size"), Some(&Value::Null));
        for key in ["font", "bold", "italic", "underline", "strike"] {
            assert!(!obj.contains_key(key), "untouched font field `{key}` must not be emitted: {params}");
        }
        app.run("para.defineNumber", params).unwrap();
        let lv = level_at(&app, 0);
        assert_eq!(lv.chr.color, TextColor::parse("C00000"));
        assert_eq!(lv.chr.size, None);
        assert_eq!(lv.chr.bold, None);
        assert_eq!(lv.chr.underline, Some(Underline::Double));
    }

    #[test]
    fn multilevel_selection_only_updates_focus_level() {
        let mut app = app_with_numbered();
        app.run("caret.set", json!({"pos": wordcraft_doc::Pos::body(1, 0)})).unwrap();
        app.run("para.indent", json!({})).unwrap();
        let lv0_before = level_at(&app, 0);
        app.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(1, 3) };
        let mut form = DefineNumberForm::new(&app);
        assert_eq!(form.text, "%2.");
        form.format = "lowerRoman".into();
        form.text = "%2)".into();
        app.run("para.defineNumber", form.params()).unwrap();
        let lv0 = level_at(&app, 0);
        let lv1 = level_at(&app, 1);
        assert_eq!(lv0.format, lv0_before.format);
        assert_eq!(lv0.text, lv0_before.text);
        assert_eq!(lv1.format, NumFormat::LowerRoman);
        assert_eq!(lv1.text, "%2)");
    }

    fn app_with_custom_numbered(fallback: NumFormat) -> WordApp {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
        a.run("select.all", json!({})).unwrap();
        a.run(
            "list.define",
            json!({"levels": [{
                "format": fallback.ooxml(),
                "customFormat": "0001, 0002, 0003, ...",
                "text": "[%1]",
            }]}),
        )
        .unwrap();
        a.run("caret.set", json!({"pos": wordcraft_doc::Pos::body(0, 0)})).unwrap();
        a
    }

    /// GEOAPP-1988 (R2 M1): `DefineNumberForm::new` recognizes custom-format lists under `Bullet`
    /// and `None` fallbacks via `Level::is_numbered`, previews `[0001]`, preserves `customFormat`
    /// on font/alignment-only edits, and still falls back to `plain()` for plain bullet/none lists.
    #[test]
    fn custom_format_under_bullet_and_none_fallback_loads_and_preserves_on_font_align_edit() {
        for fallback in [NumFormat::Decimal, NumFormat::Bullet, NumFormat::None] {
            let mut app = app_with_custom_numbered(fallback);
            let mut form = DefineNumberForm::new(&app);
            assert_eq!(form.format, fallback.ooxml(), "fallback={fallback:?}");
            assert_eq!(form.custom_format.as_deref(), Some("0001, 0002, 0003, ..."), "fallback={fallback:?}");
            assert_eq!(form.text, "[%1]", "must not reset to plain() for fallback={fallback:?}");
            assert_eq!(form.sample_label(1), "[0001]");

            // Font + alignment-only edit preserves `customFormat` end to end.
            form.align = "right".into();
            let mut font_form = FontRequest::list_label(form.font_spec()).into_form(&mut app);
            font_form.bold = true;
            form.answer(ChildAnswer::Font(Box::new(font_form)));
            let params = form.params();
            assert_eq!(params["customFormat"], json!("0001, 0002, 0003, ..."));
            app.run("para.defineNumber", params).unwrap();
            let lv = level_at(&app, 0);
            assert_eq!(lv.format, fallback);
            assert_eq!(lv.custom_format.as_deref(), Some("0001, 0002, 0003, ..."));
            assert_eq!(lv.text, "[%1]");
            assert_eq!(lv.align, Align::Right);
            assert_eq!(lv.chr.bold, Some(true));
        }

        // Plain bullet and none lists (without a recognized custom format) still reset to plain().
        for plain_kind in [NumFormat::Bullet, NumFormat::None] {
            let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
            app.run("select.all", json!({})).unwrap();
            app.run("list.define", json!({"levels": [{"format": plain_kind.ooxml(), "text": "•"}]})).unwrap();
            let form = DefineNumberForm::new(&app);
            assert_eq!(form.format, "decimal", "plain {plain_kind:?} resets to plain()");
            assert_eq!(form.custom_format, None);
            assert_eq!(form.text, "%1.");
        }
    }

    /// GEOAPP-1988 (R2 M1): changing a `[0001]` USPTO list to `upperRoman` or `decimal` through
    /// `DefineNumberForm` clears `custom_format` so the chosen standard format renders instead.
    #[test]
    fn changing_custom_format_list_to_standard_format_clears_custom_format() {
        for fallback in [NumFormat::Decimal, NumFormat::Bullet, NumFormat::None] {
            let mut app = app_with_custom_numbered(fallback);
            let mut form = DefineNumberForm::new(&app);
            form.format = "upperRoman".into();
            assert_eq!(form.sample_label(1), "[I]", "preview drops carried custom_format on format change");
            let params = form.params();
            assert!(params.get("customFormat").is_none(), "format change must not carry old customFormat: {params}");
            app.run("para.defineNumber", params).unwrap();
            let lv = level_at(&app, 0);
            assert_eq!(lv.format, NumFormat::UpperRoman);
            assert_eq!(lv.custom_format, None);
        }

        // Switching a Decimal-fallback `[0001]` list to plain `decimal` (clearing `custom_format`,
        // as picking "1, 2, 3, …" in the dropdown does) clears `lv.custom_format`.
        let mut app = app_with_custom_numbered(NumFormat::Decimal);
        let mut form = DefineNumberForm::new(&app);
        form.format = "decimal".into();
        form.custom_format = None;
        assert_eq!(form.sample_label(1), "[1]");
        let params = form.params();
        assert!(params.get("customFormat").is_none());
        app.run("para.defineNumber", params).unwrap();
        let lv = level_at(&app, 0);
        assert_eq!(lv.format, NumFormat::Decimal);
        assert_eq!(lv.custom_format, None);

        // Opening the dialog via harness on a Bullet-fallback `[0001]` list and editing alignment
        // preserves `[0001]` when confirmed.
        let app = app_with_custom_numbered(NumFormat::Bullet);
        let mut h = harness(app);
        h.run_steps(3);
        let id = crate::dialogs::open(h.state_mut(), "defineNumber", &json!({})).unwrap();
        h.run_steps(2);
        set(&mut h, id, "align", json!("right"));
        confirm(&mut h, id);
        let lv = level_at(h.state(), 0);
        assert_eq!(lv.format, NumFormat::Bullet);
        assert_eq!(lv.custom_format.as_deref(), Some("0001, 0002, 0003, ..."));
        assert_eq!(lv.text, "[%1]");
        assert_eq!(lv.align, Align::Right);
    }
}
