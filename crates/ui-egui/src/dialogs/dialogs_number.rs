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
use wordcraft_doc::props::{Align, CharProps, TextColor, Underline};
use wordcraft_doc::section::NumFormat;

use super::dialogs_bullet::ALIGNMENTS;
use super::font::{FontRequest, ListFontSpec};
use super::host::{Asks, ChildAnswer, WordForm, captioned, open_form};
use crate::WordApp;

/// Number styles offered in Define New Number Format: OOXML name and sample label.
pub const NUMBER_STYLES: [(&str, &str); 8] = [
    ("decimal", "1, 2, 3, …"),
    ("lowerLetter", "a, b, c, …"),
    ("upperLetter", "A, B, C, …"),
    ("lowerRoman", "i, ii, iii, …"),
    ("upperRoman", "I, II, III, …"),
    ("decimalZero", "01, 02, 03, …"),
    ("ordinal", "1st, 2nd, 3rd, …"),
    ("cardinalText", "One, Two, Three, …"),
];

const PREVIEW_W: f32 = 340.0;
const PREVIEW_H: f32 = 17.0 * 7.0 + 10.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DefineNumberForm {
    /// OOXML numbering format (`decimal`, `upperRoman`, `lowerLetter`, …).
    pub format: String,
    /// Number format template (e.g. `%1.`, `%1)`, `(%1)`).
    pub text: String,
    /// The number's own font; empty = the text's.
    pub font: String,
    /// The number's size in points; empty = the text's.
    pub size: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `RRGGBB`; empty or `auto` = the text's colour.
    pub color: String,
    /// `left`, `center` or `right`.
    pub align: String,
    /// 1-based level number (`1..=9`) used for preview placeholder expansion.
    #[serde(skip)]
    level_slot: u8,
}

impl DefineNumberForm {
    /// Starts from the caret paragraph's numbered level (its style, template, font formatting and
    /// alignment), or a plain `1.` when it has none.
    pub fn new(app: &WordApp) -> DefineNumberForm {
        let doc = &app.session.doc;
        let current = doc
            .para_at(&app.session.sel.focus)
            .and_then(|p| doc.styles.resolve_para(&p.props).numbering)
            .filter(|n| n.num != 0)
            .and_then(|n| doc.numbering.level(n.num, n.level).map(|l| (n.level, l)))
            .filter(|(_, l)| l.format != NumFormat::Bullet && l.format != NumFormat::None);
        match current {
            Some((lvl, l)) => DefineNumberForm {
                format: l.format.ooxml().to_string(),
                text: l.text.clone(),
                font: l.chr.font.clone().unwrap_or_default(),
                size: l.chr.size.map(|s| s.to_string()).unwrap_or_default(),
                bold: l.chr.bold.unwrap_or(false),
                italic: l.chr.italic.unwrap_or(false),
                underline: l.chr.underline.is_some_and(|u| u != Underline::None),
                strike: l.chr.strike.unwrap_or(false),
                color: match l.chr.color {
                    Some(TextColor::Rgb(c)) => c.hex(),
                    _ => String::new(),
                },
                align: match l.align {
                    Align::Center => "center",
                    Align::Right => "right",
                    _ => "left",
                }
                .into(),
                level_slot: lvl.saturating_add(1).clamp(1, 9),
            },
            None => DefineNumberForm::plain(),
        }
    }

    /// Plain `1.` in the text's own formatting, left aligned.
    pub fn plain() -> DefineNumberForm {
        DefineNumberForm {
            format: "decimal".into(),
            text: "%1.".into(),
            font: String::new(),
            size: String::new(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: String::new(),
            align: "left".into(),
            level_slot: 1,
        }
    }

    /// The number's formatting as the preview draws it, at [`Self::preview_pt`].
    pub fn chr(&self) -> CharProps {
        CharProps {
            size: Some(self.preview_pt()),
            font: (!self.font.is_empty()).then(|| self.font.clone()),
            bold: self.bold.then_some(true),
            italic: self.italic.then_some(true),
            underline: self.underline.then_some(Underline::Single),
            strike: self.strike.then_some(true),
            color: wordcraft_doc::Rgb::parse(&self.color).map(TextColor::Rgb),
            ..Default::default()
        }
    }

    /// The number's size in the preview, in points: its own size, or 11 pt when unset, clamped to
    /// what the preview's rows can show (4–20 pt).
    pub fn preview_pt(&self) -> f32 {
        let pt = self.size.trim().parse::<f32>().ok().filter(|pt| pt.is_finite() && (1.0..=1638.0).contains(pt)).unwrap_or(11.0);
        pt.clamp(4.0, 20.0)
    }

    /// Sample label string for 1-based item `n`.
    pub fn sample_label(&self, n: u32) -> String {
        let fmt = NumFormat::from_ooxml(&self.format);
        let formatted = fmt.format(n);
        let token = format!("%{}", self.level_slot.max(1));
        if self.text.contains(&token) {
            self.text.replace(&token, &formatted)
        } else if self.text.contains("%1") {
            self.text.replace("%1", &formatted)
        } else {
            self.text.clone()
        }
    }

    /// The `para.defineNumber` params this form stands for.
    pub fn params(&self) -> Value {
        let mut v = json!({
            "format": if self.format.is_empty() { "decimal" } else { self.format.as_str() },
            "text": self.text,
            "font": self.font,
            "align": if self.align.is_empty() { "left" } else { self.align.as_str() },
            "bold": self.bold,
            "italic": self.italic,
            "underline": self.underline,
            "strike": self.strike,
        });
        let size = self.size.trim();
        if !size.is_empty() {
            v["size"] = match size.parse::<f64>() {
                Ok(pt) if pt.is_finite() => json!(pt),
                _ => json!(size),
            };
        } else {
            v["size"] = Value::Null;
        }
        v["color"] = json!(if wordcraft_doc::Rgb::parse(&self.color).is_some() { self.color.as_str() } else { "auto" });
        v
    }

    fn font_spec(&self) -> ListFontSpec {
        ListFontSpec {
            font: self.font.clone(),
            size: self.size.clone(),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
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
        let style_entries: Vec<Entry<String>> = NUMBER_STYLES.iter().map(|(k, n)| Entry::new((*k).to_string(), Label::from(tl!(n)))).collect();
        let current_fmt = if self.format.is_empty() { "decimal".to_string() } else { self.format.clone() };
        let style_label = Label::from(tl!("Number style:"));
        let chosen = Field::new(style_label.clone())
            .show(ui, |ui, _| {
                Select::new(style_label.clone(), Bind::given(Mixed::Same(current_fmt.clone())), &style_entries).show(ui).value().cloned()
            })
            .inner
            .flatten();
        if let Some(fmt) = chosen {
            self.format = fmt;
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
                self.font = name;
            }
            self.size = font.size.map(|s| s.to_string()).unwrap_or_default();
            self.bold = font.bold;
            self.italic = font.italic;
            self.underline = font.underline;
            self.strike = font.strike;
            self.color = font.color.clone();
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
}
