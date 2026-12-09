//! The ribbon's Breaks menu: its controls carry a name, and each item inserts the break it says.

use serde_json::json;
use wordcraft_engine::Session;
use wordcraft_ui_egui::{Services, WordApp};

/// A WordCraft window on `tab`, ready for ribbon clicks.
fn tab_window(tab: &str) -> egui_kittest::Harness<'static, WordApp> {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("one\ntwo")), Services::default());
    // The labels below are English; an integration test otherwise follows the machine's language.
    app.ui.language = "en".into();
    let mut h = crate::harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..6 {
        crate::harness::frame(&mut h);
    }
    h.state_mut().run("ui.tab", json!({"tab": tab})).unwrap();
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    h
}

/// Open the ribbon menu button labelled `button` and click the item labelled `item`.
fn click_menu_item(h: &mut egui_kittest::Harness<'static, WordApp>, button: &str, item: &str) {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
    for _ in 0..3 {
        crate::harness::frame(h);
    }
    // Menu rows are framework rows, not buttons: match on the name alone.
    h.query_all(egui_kittest::kittest::By::new().label_contains(item))
        .find(|n| n.accesskit_node().label().as_deref().map(str::trim) == Some(item))
        .unwrap_or_else(|| panic!("the {item} item is in the {button} menu"))
        .click();
    // The frame after the click hands the app the command the menu row fired, which it runs.
    for _ in 0..3 {
        crate::harness::frame(h);
    }
}

#[test]
fn page_break_from_the_menu_adds_a_page() {
    let mut h = tab_window("Layout");
    let before = h.state_mut().session.layout().pages.len();
    click_menu_item(&mut h, "Breaks", "Page");
    let after = h.state_mut().session.layout().pages.len();
    assert!(after > before, "the menu Page break added a page (was {before}, now {after})");
}

#[test]
fn insert_section_break_menu_creates_each_section_break_kind() {
    use wordcraft_doc::section::SectionStart;

    for (item, want) in [
        ("Next Page", SectionStart::NextPage),
        ("Continuous", SectionStart::Continuous),
        ("Even Page", SectionStart::EvenPage),
        ("Odd Page", SectionStart::OddPage),
    ] {
        let mut h = tab_window("Insert");
        let pages_before = h.state_mut().session.layout().pages.len();
        click_menu_item(&mut h, "Section Break", item);
        assert_eq!(h.state().session.doc.sections().len(), 2, "Insert › Section Break › {item} adds a section");
        assert_eq!(h.state().session.doc.last_section.start, want, "Insert › Section Break › {item} sets start kind");
        if want == SectionStart::NextPage {
            let pages_after = h.state_mut().session.layout().pages.len();
            assert!(pages_after > pages_before, "Next Page section break adds a page");
        }
    }
}

#[test]
fn insert_section_break_button_disables_inside_table() {
    use egui_kittest::kittest::{NodeT, Queryable};

    let mut h = tab_window("Insert");
    h.state_mut().run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    let btn = h.get_by_role_and_label(egui::accesskit::Role::Button, "Section Break");
    assert!(btn.accesskit_node().is_disabled(), "Section Break disables inside a table cell");
}

#[test]
fn layout_breaks_menu_inserts_section_break() {
    use wordcraft_doc::section::SectionStart;

    let mut h = tab_window("Layout");
    click_menu_item(&mut h, "Breaks", "Next Page");
    assert_eq!(h.state().session.doc.sections().len(), 2);
    assert_eq!(h.state().session.doc.last_section.start, SectionStart::NextPage);
}

#[test]
fn search_commands_finds_and_inserts_section_breaks() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use wordcraft_doc::section::SectionStart;

    let mut h = tab_window("Home");
    h.state_mut().run("view.focus", json!({"value": true})).unwrap();
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    h.state_mut().run("ui.dialog", json!({"name": "commands"})).unwrap();
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    h.event(egui::Event::Text("section break".into()));
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    for label in ["Section Break (Next Page)", "Section Break (Continuous)", "Section Break (Even Page)", "Section Break (Odd Page)"] {
        assert!(h.query(egui_kittest::kittest::By::new().role(Role::ListBoxOption).label_contains(label)).is_some(), "Search Commands lists {label}");
    }
    h.query(egui_kittest::kittest::By::new().role(Role::ListBoxOption).label_contains("Section Break (Continuous)"))
        .expect("Continuous section break search result")
        .click();
    for _ in 0..3 {
        crate::harness::frame(&mut h);
    }
    assert_eq!(h.state().session.doc.sections().len(), 2);
    assert_eq!(h.state().session.doc.last_section.start, SectionStart::Continuous);
}
