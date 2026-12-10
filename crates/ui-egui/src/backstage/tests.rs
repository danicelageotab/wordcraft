use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use egui_kittest::kittest::Queryable;
use serde_json::json;

use crate::{Services, WordApp};

/// A window with an empty document.
fn new_app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default())
}

/// A window whose file service is `files`: every pick and save of the page goes to it.
fn app_with_files(files: &Arc<ScriptedFiles>) -> WordApp {
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    new_app().with_host(Arc::new(host))
}

/// The app in a window of `size`, run until it settles.
fn harness(a: WordApp, size: egui::Vec2) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(size).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    h
}

/// A 1440 × 900 window showing File on `page`.
fn file_page(mut a: WordApp, page: &str) -> egui_kittest::Harness<'static, WordApp> {
    a.run("ui.backstage", json!({"value": true, "page": page})).unwrap();
    harness(a, egui::vec2(1440.0, 900.0))
}

/// A recent row by its file name. The framework names a row with its folder after the file name
/// (`name` then the path), so a row is found by that prefix, not by the exact label.
fn recent_row<'a>(h: &'a egui_kittest::Harness<'static, WordApp>, name: &'a str) -> Option<egui_kittest::Node<'a>> {
    h.query_all_by_label_contains(name).next()
}

/// #1714: every side-menu item has its own icon, and each icon is one the app registers or the
/// framework catalogue has (an unknown name would draw nothing useful).
#[test]
fn every_side_menu_item_has_a_drawn_icon() {
    let mut names = std::collections::HashSet::new();
    for (id, _, icon) in super::PAGES {
        assert!(names.insert(icon), "{id}: {icon} is used twice");
        let app_has = crate::icons::WORDCRAFT_ICONS.icons.iter().any(|(name, _)| *name == icon);
        let catalogue_has = craft::ui::primitives::icon_names().contains(&icon);
        assert!(app_has || catalogue_has, "{id}: {icon} is in neither the app's icon set nor the catalogue");
    }
}

/// #2938: opening a deleted file from Recent keeps File open and the page shows the error instead
/// of closing it on a greyed-out window.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn opening_a_missing_recent_file_keeps_file_open_with_the_error() {
    let missing = std::env::temp_dir().join(format!("wordcraft-missing-{}.docx", std::process::id()));
    let name = missing.file_name().unwrap().to_string_lossy().into_owned();
    let mut a = new_app();
    a.ui.recent = vec![missing.to_string_lossy().into_owned()];
    let mut h = file_page(a, "open");
    recent_row(&h, name.as_str()).expect("the missing file's row shows").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().ui.backstage, "File stays open");
    let err = h.state().backstage_state.open_error.clone().expect("the page kept the error");
    assert!(!err.is_empty());
    h.get_by_label(err.as_str());
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_fixture() -> (WordApp, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "wordcraft-recovery-ui-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let id = "0123456789abcdef0123456789abcdef";
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("snapshot-00000000000000000001.json"),
        serde_json::to_vec(&json!({
            "version": 1, "generation": 1, "info": {"id": id, "name": "Synthetic draft", "savedAt": "2026-10-11T10:42:00Z"},
            "document": wordcraft_doc::Document::from_text("Recovered synthetic work")
        }))
        .unwrap(),
    )
    .unwrap();
    let mut app = new_app();
    app.ui.language = "en".into();
    (app, root)
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_app() -> (WordApp, std::path::PathBuf) {
    let (mut app, root) = recovery_fixture();
    app.session.enable_recovery(root.clone(), std::sync::Arc::new(|| {})).unwrap();
    (app, root)
}

/// Hold discovery polling until the accessible control has dispatched its command.
/// Warming up first keeps font installation independent of worker timing.
#[cfg(not(target_arch = "wasm32"))]
fn pending_recovery_harness(app: WordApp, root: &std::path::Path) -> (egui_kittest::Harness<'static, WordApp>, std::rc::Rc<std::cell::Cell<bool>>) {
    let poll = std::rc::Rc::new(std::cell::Cell::new(true));
    let gate = poll.clone();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        move |ui, app: &mut WordApp| {
            if gate.get() {
                app.logic(&ui.ctx().clone());
            }
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    poll.set(false);
    h.state_mut().session.enable_recovery(root.to_path_buf(), std::sync::Arc::new(|| {})).unwrap();
    assert!(!h.state().session.recovery_ready());
    (h, poll)
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_harness(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn settle_recovery(h: &mut egui_kittest::Harness<'_, WordApp>) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        h.run_steps(2);
        if h.state().session.recovery_ready() && !h.state().session.recovery_busy() {
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // Worker completion is a state boundary; egui needs subsequent frames to finish
    // font installation/layout and expose the resulting buttons to AccessKit.
    h.run_steps(4);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_does_not_replace_an_explicit_new_document() {
    for template in ["Blank document", "Report"] {
        let (mut app, root) = recovery_fixture();
        app.ui.backstage = true;
        // The Info page has no New or Open button of its own, so the names below are the side menu's.
        app.ui.backstage_page = "info".into();
        let (mut h, poll) = pending_recovery_harness(app, &root);
        let previous = h.state().session.document_id();
        h.get_by_label("New").click();
        h.run_steps(4);
        h.get_by_label(template).click();
        h.run_steps(4);
        assert!(!h.state().session.recovery_ready());
        let document = h.state().session.document_id();
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_ne!(document, previous);
        poll.set(true);
        settle_recovery(&mut h);
        assert!(!h.state().ui.backstage, "the requested template must stay visible");
        assert_eq!(h.state().session.document_id(), document);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), text);
        assert_eq!(h.state().session.recovery_documents().len(), 1, "older copies remain available");
        h.state_mut().ui.backstage = true;
        h.run_steps(4);
        h.get_by_label("Recover").click();
        h.run_steps(4);
        assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
        drop(h);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_does_not_replace_an_explicitly_opened_file() {
    let (_first, root) = recovery_fixture();
    let path = root.join("Requested.txt");
    std::fs::write(&path, "Requested synthetic document").unwrap();
    // The Browse… pick is answered with the file.
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path])]));
    let mut app = app_with_files(&files);
    app.ui.language = "en".into();
    app.ui.backstage = true;
    app.ui.backstage_page = "info".into();
    let (mut h, poll) = pending_recovery_harness(app, &root);
    let previous = h.state().session.document_id();
    h.get_by_label("Open").click();
    h.run_steps(4);
    h.get_by_label("Browse…").click();
    h.run_steps(4);
    assert!(!h.state().session.recovery_ready());
    let document = h.state().session.document_id();
    assert_ne!(document, previous);
    poll.set(true);
    settle_recovery(&mut h);
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.document_id(), document);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Requested synthetic document");
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.state_mut().ui.backstage = true;
    h.run_steps(4);
    h.get_by_label("Recover").click();
    h.run_steps(4);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_page_keeps_dismissed_copies_and_confirms_discard() {
    let (app, root) = recovery_app();
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
    h.get_by_label("Continue without restoring").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.state_mut().run("file.recover", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Discard…").click();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("discardRecovery")), "the discard is confirmed first");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.get_by_label("Discard…").click();
    h.run_steps(4);
    h.get_by_label("Discard").click();
    settle_recovery(&mut h);
    assert!(h.state().session.recovery_documents().is_empty());
    assert!(h.query_by_label("No recovery copies.").is_some());
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_restore_into_start_screen_closes_backstage_and_clears_no_document() {
    let (mut app, root) = recovery_app();
    // Mirror startup on File > Home (`start_screen()` sets `no_document` on the blank document).
    app.start_screen();
    assert!(!app.has_document());
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
    let initial_doc = h.state().session.document_id();
    h.get_by_label("Restore").click();
    settle_recovery(&mut h);
    assert_ne!(h.state().session.document_id(), initial_doc);
    assert_eq!(h.state().session.documents().len(), 1, "replaces the untouched blank document");
    assert!(!h.state().ui.backstage, "Backstage closes after restoring into an untouched blank");
    assert!(h.state().has_document(), "no_document clears once the restored document is shown");
    assert!(h.state().session.dirty);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Recovered synthetic work");
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_restore_opens_beside_unsaved_work_without_autosave_permission() {
    let (app, root) = recovery_app();
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    h.state_mut().execute("text.insert", json!({"text": "Current unsaved work"})).unwrap();
    let work = h.state().session.document_id();
    h.state_mut().autosave_path = Some(root.join("must-not-write.docx"));
    h.state_mut().run("file.recover", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.get_by_label("Restore").click();
    settle_recovery(&mut h);
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "nothing is replaced, so nothing to ask");
    assert_ne!(h.state().session.document_id(), work);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Recovered synthetic work");
    assert!(h.state().session.dirty && h.state().session.path.is_none());
    assert!(h.state().autosave_path.is_none());
    assert!(!h.state().ui.backstage);
    let kept = h.state_mut().session.with_document(work, |s| s.doc.plain_text(wordcraft_doc::StoryRef::Body)).unwrap();
    assert_eq!(kept, "Current unsaved work");
    assert!(h.state().session.recovery_documents().is_empty(), "the restored document keeps the copy");
    assert!(!root.join("must-not-write.docx").exists());
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

fn personal_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("wc-ui-personal-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_template(path: &std::path::Path, text: &str) {
    let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": text})).unwrap();
    wordcraft_engine::io::save_path(path, &s.doc).unwrap();
}

fn new_page_harness(templates: Option<std::path::PathBuf>) -> egui_kittest::Harness<'static, WordApp> {
    let services = Services { templates_dir: templates, ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    a.run("ui.backstage", json!({"value": true, "page": "new"})).unwrap();
    harness(a, egui::vec2(1440.0, 1100.0))
}

/// Types `text` into New's search field in place of what is there, as a person would: focus the
/// field, select its text and type over it.
fn search_for(h: &mut egui_kittest::Harness<'static, WordApp>, text: &str) {
    h.get_by_label("Search for templates").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    if !text.is_empty() {
        h.get_by_label("Search for templates").type_text(text);
    }
    h.run_steps(3);
}

/// File › New lists the user templates folder's templates under Personal (#2852), by
/// category; the search covers them; a click makes an untitled document attached to the
/// template.
#[test]
fn new_lists_personal_templates_and_opens_one() {
    let dir = personal_dir("gallery");
    let memo = dir.join("Team memo.dotx");
    write_template(&memo, "Memo from the template");
    std::fs::create_dir_all(dir.join("Legal")).unwrap();
    write_template(&dir.join("Legal").join("Contract.dotx"), "Contract");
    let mut h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("Personal").is_some(), "New has a Personal section");
    assert!(h.query_by_label("Team memo").is_some(), "{:?}", h.state().user_templates_dir());
    assert!(h.query_by_label("Legal").is_some(), "a subfolder is a category");
    assert!(h.query_by_label("Report").is_some(), "the built-in templates stay");

    // The search covers both.
    search_for(&mut h, "memo");
    assert!(h.query_by_label("Team memo").is_some(), "search finds a personal template");
    assert!(h.query_by_label("Contract").is_none() && h.query_by_label("Report").is_none());
    search_for(&mut h, "zzz");
    assert!(h.query_by_label("No templates match your search.").is_some());
    search_for(&mut h, "");

    h.get_by_label("Team memo").click();
    h.run_steps(4);
    let a = h.state();
    assert!(!a.ui.backstage, "File closes");
    assert_eq!(a.session.path, None, "an untitled document");
    assert_eq!(a.session.doc.settings.attached_template.as_deref(), Some(memo.to_string_lossy().as_ref()));
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Memo from the template"));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #7373: Personal template cards in File › New paint a white page surface and document icon.
#[test]
fn personal_template_cards_render_as_page_cards() {
    let dir = personal_dir("card-paint");
    let memo = dir.join("Proposal.dotx");
    write_template(&memo, "Proposal template text");
    let h = new_page_harness(Some(dir.clone()));
    let card = h.query_by_label("Proposal");
    assert!(card.is_some(), "personal template tile exists");
    let rect = card.unwrap().rect();
    assert!(rect.height() > rect.width(), "personal template card is portrait oriented");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty (or not yet made) templates folder says where templates come from; no folder (the
/// web) shows no Personal section. Home keeps only the built-ins.
#[test]
fn personal_section_empty_state_and_no_folder() {
    let dir = personal_dir("empty").join("Templates");
    let h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("Templates you save in your templates folder show up here.").is_some());
    assert!(!dir.exists(), "listing doesn't make the folder");
    drop(h);
    let h = new_page_harness(None);
    assert!(h.query_by_label("Personal").is_none());
}

/// A folder chosen in File › Options › Advanced › File locations replaces the app's own.
#[test]
fn the_options_folder_replaces_the_default() {
    let own = personal_dir("own");
    write_template(&own.join("Own.dotx"), "x");
    let chosen = personal_dir("chosen");
    write_template(&chosen.join("Chosen.dotx"), "y");
    let mut h = new_page_harness(Some(own.clone()));
    assert!(h.query_by_label("Own").is_some());
    h.state_mut().run("file.options", json!({"userTemplatesFolder": chosen.to_string_lossy()})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Chosen").is_some(), "the chosen folder is listed");
    assert!(h.query_by_label("Own").is_none());
    drop(h);
    let _ = std::fs::remove_dir_all(&own);
    let _ = std::fs::remove_dir_all(&chosen);
}

/// A personal template opens a new document like New does: nothing is asked, and the
/// document with unsaved changes stays open beside it.
#[test]
fn a_personal_template_opens_beside_unsaved_work() {
    let dir = personal_dir("dirty");
    let memo = dir.join("Memo.dotx");
    write_template(&memo, "From the template");
    let mut h = new_page_harness(Some(dir.clone()));
    h.state_mut().run("document.setText", json!({"text": "Unsaved work"})).unwrap();
    let first = h.state().session.document_id();
    h.get_by_label("Memo").click();
    h.run_steps(3);
    let body = |h: &egui_kittest::Harness<'static, WordApp>| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "nothing is asked");
    assert!(body(&h).contains("From the template"));
    assert_eq!(h.state().session.doc.settings.attached_template.as_deref(), Some(memo.to_string_lossy().as_ref()));
    h.state_mut().run("view.switchWindows", json!({"id": first})).unwrap();
    assert_eq!(body(&h), "Unsaved work", "the unsaved document is still open");
    assert!(h.state().session.dirty);
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The templates folder is read when New is shown and on Refresh, not on every frame: a file
/// added while New stays open appears only after Refresh, and one added while away appears on the
/// next visit.
#[test]
fn personal_templates_are_listed_once_per_visit_and_on_refresh() {
    let dir = personal_dir("refresh");
    write_template(&dir.join("First.dotx"), "x");
    let mut h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("First").is_some(), "listed when New is shown");
    write_template(&dir.join("Second.dotx"), "y");
    h.run_steps(20);
    assert!(h.query_by_label("Second").is_none(), "not listed again while New stays open");
    h.get_by_label("Refresh").click();
    h.run_steps(3);
    assert!(h.query_by_label("Second").is_some(), "Refresh shows the new template");
    // Leaving New and coming back reads the folder again.
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h.run_steps(2);
    write_template(&dir.join("Third.dotx"), "z");
    assert!(h.query_by_label("Third").is_none(), "New is not shown, so nothing lists it");
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "new"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Third").is_some(), "a new visit to New lists it");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved templates folder that is a network path, or gone, gives way to the app's own.
#[test]
fn an_unusable_saved_folder_falls_back_to_the_apps_own() {
    let own = personal_dir("fallback");
    let services = Services { templates_dir: Some(own.clone()), ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    for bad in [r"\\host\share".to_string(), "//host/share".into(), own.join("gone").to_string_lossy().into_owned(), "relative".into()] {
        a.session.prefs.user_templates_folder = Some(bad.clone());
        assert_eq!(a.user_templates_dir(), Some(own.clone()), "{bad}");
    }
    a.session.prefs.user_templates_folder = Some(own.to_string_lossy().into_owned());
    assert_eq!(a.user_templates_dir(), Some(own.clone()));
    let _ = std::fs::remove_dir_all(&own);
}

/// A recent row's Remove (the Delete key on the focused row) and Clear Recent Files (the row's
/// context menu) end in `ui.recentRemove` and `ui.recentClear`: the app's list loses one entry,
/// then all of them, and the page stays open.
#[test]
fn recent_rows_can_be_removed_one_by_one_or_all_at_once() {
    let mut a = new_app();
    a.ui.recent = vec!["/tmp/alpha.docx".into(), "/tmp/beta.docx".into()];
    let mut h = file_page(a, "open");
    assert!(recent_row(&h, "alpha.docx").is_some() && recent_row(&h, "beta.docx").is_some(), "both rows show");
    recent_row(&h, "alpha.docx").expect("alpha's row shows").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(4);
    assert_eq!(h.state().ui.recent, ["/tmp/beta.docx".to_string()], "Remove takes its own row");
    assert!(h.state().ui.backstage, "removing opens nothing");
    assert!(recent_row(&h, "alpha.docx").is_none() && recent_row(&h, "beta.docx").is_some());
    recent_row(&h, "beta.docx").expect("beta's row shows").click_secondary();
    h.run_steps(3);
    h.get_by_label("Clear Recent Files").click();
    h.run_steps(4);
    assert!(h.state().ui.recent.is_empty(), "Clear empties the list");
    assert!(recent_row(&h, "beta.docx").is_none());
}

/// #260, #262: the Info fields once lost typed text when File was left by Escape (or the
/// browser's Save) before the field lost focus, and dropped the document's last editor and
/// title or author. Typing now lands in the document as it happens, one undo step per field,
/// and the browser's Save hands it over with the save stamps advanced.
#[test]
fn info_fields_keep_typed_properties_through_a_web_save() {
    use egui::accesskit::Role;
    // A browser host: the save is a download, answered with the suggested name.
    let files = Arc::new(ScriptedFiles::new().in_browser().saving_suggested());
    let mut a = app_with_files(&files);
    a.session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("XYZ"));
    a.session.author = "GAMMA".into();
    let mut h = file_page(a, "info");
    for (field, text) in [("Title", "ALPHA"), ("Author", "BETA")] {
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run_steps(2);
        for c in text.chars() {
            h.get_by_role_and_label(Role::TextInput, field).type_text(&c.to_string());
            h.run_steps(2);
        }
        assert_eq!(h.get_by_role_and_label(Role::TextInput, field).value().as_deref(), Some(text), "{field} shows what was typed");
    }
    let core = h.state().session.doc.core.clone();
    assert_eq!((core.title.as_str(), core.creator.as_str()), ("ALPHA", "BETA"));
    assert!(h.state().session.dirty, "the property edits are unsaved changes");

    // Save (web: handed to the browser) writes them into docProps/core.xml, with fresh save stamps.
    let a = h.state_mut();
    let created = a.session.doc.core.created.clone();
    a.run("file.save", json!({})).unwrap();
    a.run("file.save", json!({})).unwrap();
    let name = files.requests().last().and_then(|r| r.file_name.clone()).expect("the save asked for a name");
    let bytes = files.file(std::path::Path::new(&name)).expect("the save handed over its bytes");
    let back = wordcraft_engine::io::open_bytes(&name, &bytes).unwrap();
    assert_eq!((back.core.title.as_str(), back.core.creator.as_str()), ("ALPHA", "BETA"));
    assert_eq!(back.core.last_modified_by, "GAMMA");
    assert_eq!(back.core.revision, core.revision + 2, "each save advances the revision");
    assert!(created.is_empty() && !back.core.created.is_empty(), "the first save sets the creation time");
    assert!(!back.core.modified.is_empty());
    assert!(!a.session.dirty);

    // Each field's typing is one undo step.
    a.session.run("edit.undo", &json!({})).unwrap();
    assert_eq!((a.session.doc.core.title.as_str(), a.session.doc.core.creator.as_str()), ("ALPHA", ""));
    a.session.run("edit.undo", &json!({})).unwrap();
    assert_eq!(a.session.doc.core.title, "");
}

/// #3467, #3535: a system dialog that never shows up doesn't leave Save As stuck: Browse in
/// WordCraft… asks the file service for its own chooser (`fallback`), and the path it answers is
/// where the document is saved.
#[test]
#[cfg(all(unix, not(target_os = "macos")))]
fn save_as_saves_in_wordcraft_when_the_system_dialog_never_shows() {
    // A native save writes the picked path itself (the file service only answers where), so the
    // path is one in a folder of our own.
    let dir = std::env::temp_dir().join(format!("wordcraft-save-own-browser-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("kept.docx");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![saved.clone()])]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "Saved past a silent portal"})).unwrap();
    let mut h = file_page(a, "saveAs");
    assert!(files.requests().is_empty(), "nothing is asked until a button is pressed");
    h.get_by_label("Browse in WordCraft…").click();
    h.run_steps(6);
    let asked = files.requests();
    assert_eq!(asked.len(), 1, "one pick: {asked:?}");
    assert!(asked[0].fallback, "the request asks for WordCraft's own chooser");
    assert_eq!(asked[0].kind, craft::host::PickKind::Save);
    assert_eq!(h.state().session.path.as_deref(), Some(saved.as_path()));
    assert!(!h.state().ui.backstage, "the page closes once saved");
    let bytes = std::fs::read(&saved).expect("the picked path holds the saved document");
    let _ = std::fs::remove_dir_all(&dir);
    let back = wordcraft_engine::io::open_bytes("kept.docx", &bytes).unwrap();
    assert!(back.plain_text(wordcraft_doc::StoryRef::Body).contains("Saved past a silent portal"));
}

/// #3535: File › Export offers WordCraft's own chooser as well, for its formats: the request
/// asks for the fallback with the PDF type.
#[test]
#[cfg(all(unix, not(target_os = "macos")))]
fn export_page_offers_wordcrafts_own_browser() {
    let files = Arc::new(ScriptedFiles::new());
    let mut h = file_page(app_with_files(&files), "export");
    h.get_by_label("Browse in WordCraft…").click();
    h.run_steps(4);
    let asked = files.requests();
    let request = asked.last().expect("the button asked the file service");
    assert!(request.fallback, "the request asks for WordCraft's own chooser: {request:?}");
    assert!(request.filters.iter().any(|f| f.extensions.iter().any(|e| e == "pdf")), "with the PDF type: {request:?}");
}

/// The side menu's rows go where the page says: Save on an unnamed document opens Save As and no
/// file dialog; Save on a named one saves and closes File; Close on a clean document closes it at
/// once and on an edited one asks first (#1124, #1712); Save As opens its page.
#[test]
fn backstage_save_navigates_to_save_as_when_unnamed() {
    // Save, unnamed.
    let files = Arc::new(ScriptedFiles::new());
    let mut h = file_page(app_with_files(&files), "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs", "unnamed Save opens Save As page");
    assert!(h.state().ui.backstage, "backstage remains open");
    assert!(files.requests().is_empty(), "no file dialog");

    // Save, named.
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-save-named-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("named.docx");
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Named"})).unwrap();
    a.run("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    a.run("text.insert", json!({"text": " and edited"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "a successful save closes File");
    assert!(!h.state().session.dirty, "and the changes are saved");
    let _ = std::fs::remove_dir_all(&dir);

    // Close, clean.
    let mut h = file_page(new_app(), "home");
    h.get_by_label("Close").click();
    h.run_steps(1);
    assert!(h.state().closing.is_none(), "no prompt");
    assert!(!h.state().has_document() && !h.state().quit_requested);

    // Close, edited: asks; Cancel keeps the document and the page, Don't Save closes the document.
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Draft"})).unwrap();
    let mut h = file_page(a, "info");
    let export = h.get_by_label("Export").rect().min.y;
    assert!(h.get_by_label("Close").rect().min.y > export, "Close comes after Export");
    h.get_by_label("Close").click();
    h.run_steps(4);
    assert!(h.state().closing.is_some(), "unsaved changes ask first");
    assert!(h.state().has_document());
    h.state_mut().run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    h.run_steps(4);
    assert!(h.state().has_document(), "Cancel keeps the document open");
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "info", "Cancel leaves the Backstage as it was");
    h.get_by_label("Close").click();
    h.run_steps(4);
    h.state_mut().run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(!h.state().has_document() && !h.state().quit_requested, "Don't Save closes the document, not the window (#1712)");

    // Save As.
    let mut h = file_page(new_app(), "home");
    h.get_by_label("Save As").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs");
}

/// Repro: a brand-new document, typed text, File > Save (unnamed) > Save As page > Browse…,
/// answered by the file service, should land back on the document, not the "no document" screen.
#[test]
fn backstage_save_browse_native_dialog_lands_on_the_document() {
    // A native save writes the picked path itself, so the path is one in a folder of our own.
    let dir = std::env::temp_dir().join(format!("wordcraft-save-browse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Document1.docx");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "Hello from the repro"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs", "unnamed Save opens Save As page");
    h.get_by_label("Browse…").click();
    h.run_steps(6);
    assert!(h.state().session.path.as_deref() == Some(path.as_path()), "the document was saved to the picked path");
    assert!(path.is_file(), "the picked path holds the document");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!h.state().ui.backstage, "backstage closes once saved");
    assert!(h.state().has_document(), "the document stays open after Save");
}

/// GEOAPP-1793: clicking File > Save As > Browse… in browser/hosted mode hands the document to
/// `Files::save` with `save_as: true` and closes Backstage instead of failing silently with
/// `Picked::Unavailable` from `Files::pick`.
#[test]
fn backstage_save_as_browse_in_browser_saves_with_save_as_flag() {
    let files = Arc::new(ScriptedFiles::new().in_browser().saving_suggested());
    let mut a = app_with_files(&files);
    a.session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Browser Save As copy"));
    a.session.path = Some(std::path::PathBuf::from("original.docx"));
    let mut h = file_page(a, "home");
    h.get_by_label("Save As").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs");
    h.get_by_label("Browse…").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "backstage closes after browser Save As");
    assert!(h.state().has_document(), "the document stays open");
    let req = files.requests().pop().expect("Browse… should invoke Files::save");
    assert!(req.save_as, "Browse… must send save_as: true");
    assert_eq!(req.file_name.as_deref(), Some("original.docx"));
    let bytes = files.file(std::path::Path::new("original.docx")).expect("serialized .docx bytes");
    let back = wordcraft_engine::io::open_bytes("original.docx", &bytes).unwrap();
    assert_eq!(back.plain_text(wordcraft_doc::StoryRef::Body), "Browser Save As copy");
}

/// GEOAPP-2004: clicking File > Export > PDF document (*.pdf) and File > Print > Save these
/// pages as PDF… in browser/hosted mode hands the PDF bytes to `Files::save` with `save_as: false`
/// and closes Backstage instead of failing silently with `Picked::Unavailable` from `Files::pick`.
#[test]
fn backstage_export_and_print_pdf_in_browser_save_pdf_copy() {
    let files = Arc::new(ScriptedFiles::new().in_browser().saving_suggested());
    let mut a = app_with_files(&files);
    a.session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Browser PDF export"));
    a.session.path = Some(std::path::PathBuf::from("brief.docx"));
    a.session.dirty = true;
    let mut h = file_page(a, "home");

    // File > Export > PDF document (*.pdf)
    h.get_by_label("Export").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "export");
    h.get_by_label("PDF document (*.pdf)").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "backstage closes after browser Export > PDF");
    assert!(h.state().session.dirty, "exporting PDF leaves the document dirty");
    let req = files.requests().pop().expect("Export > PDF should invoke Files::save");
    assert!(!req.save_as, "Export > PDF must send save_as: false");
    assert_eq!(req.file_name.as_deref(), Some("brief.pdf"));
    assert!(files.file(std::path::Path::new("brief.pdf")).is_some_and(|b| b.starts_with(b"%PDF-")));

    // File > Print > Save these pages as PDF…
    h.state_mut().ui.backstage = true;
    h.state_mut().ui.backstage_page = "print".into();
    h.run_steps(4);
    h.get_by_label("Save these pages as PDF…").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "backstage closes after browser Print > Save these pages as PDF…");
    assert!(h.state().session.dirty, "printing to PDF leaves the document dirty");
    let req = files.requests().pop().expect("Print > Save these pages as PDF… should invoke Files::save");
    assert!(!req.save_as, "Print > Save these pages as PDF… must send save_as: false");
    assert_eq!(req.file_name.as_deref(), Some("brief.pdf"));
    assert!(files.file(std::path::Path::new("brief.pdf")).is_some_and(|b| b.starts_with(b"%PDF-")));
}

/// The Save As page's own render loop skips the status bar while Backstage is open, so a
/// write failure (no permission, disk full, a bad path) needs its own place to say why, or
/// the page just sits there with a Browse… button and no clue.
#[test]
fn backstage_save_browse_write_failure_shows_on_the_save_as_page() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Failed("the disk is full".into())]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "unsaved text"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    h.get_by_label("Browse…").click();
    h.run_steps(6);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "saveAs", "nothing was actually saved");
    let msg = h.state().status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(!msg.is_empty(), "the failure set a status message");
    // The same text is rendered on the Save As page itself, not just the (invisible, while
    // Backstage is open) status bar.
    h.get_by_label(msg.as_str());
}

/// Info shows each property's name beside its field, the names in one column at the fields' start, as production's
/// table did; the port once named the fields for assistive technology only, so the page showed five bare boxes.
#[test]
fn info_properties_show_their_names_beside_the_fields() {
    use egui::accesskit::Role;
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let h = file_page(a, "info");
    // The framework paints a `Field`'s side label as part of the field (the label step names the control by it and
    // claims the label's input), so the label has no node of its own to find: the room it takes beside the field
    // is what shows. The fields start well right of the column's start, where the full-width button below them
    // begins, and each is named by its label for assistive technology.
    let column = h.get_by_label("Advanced Properties…").rect().min.x;
    let mut fields = Vec::new();
    for name in ["Title", "Subject", "Author", "Keywords", "Category"] {
        let field = h.get_by_role_and_label(Role::TextInput, name).rect();
        assert!(field.min.x >= column + 40.0, "{name}'s label has room before its field: column {column}, field {field:?}");
        fields.push(field);
    }
    let first = fields.first().map(|f| f.min.x).unwrap_or_default();
    assert!(fields.iter().all(|f| (f.min.x - first).abs() < 1.0), "the fields line up: {fields:?}");
}

/// The Print page's preview takes the room beside the settings, as production's: the port once showed it as a
/// thumbnail in a content-sized row at the top of the page.
#[test]
fn print_preview_fills_the_page_beside_the_settings() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = file_page(a, "print");
    h.run_steps(6);
    let pane = h.query_all_by_label("Sheet 1 of 1").map(|node| node.rect()).max_by(|a, b| a.height().total_cmp(&b.height()));
    let pane = pane.expect("the preview shows the first sheet");
    assert!(pane.height() > 500.0, "the preview takes the page's height: {pane:?}");
    let pdf = h.get_by_label("PDF document (*.pdf)").rect();
    assert!(pane.min.x > pdf.max.x, "the preview is beside the settings: {pane:?} {pdf:?}");
    // Production's settings column is 380 pt (a dialog's least content width); the column shares the name "Print" with
    // the side menu's row and the Print heading, and is the tallest of them.
    let column = h.query_all_by_label("Print").map(|node| node.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the settings column");
    assert!((370.0..=420.0).contains(&column.width()), "the settings column is production's 380 pt: {column:?}");
}

/// #6639: when the whole side menu fits, About sits in its footer, below the last page row.
#[test]
fn about_stays_at_the_bottom_of_a_side_menu_that_fits() {
    let h = file_page(new_app(), "home");
    let about = h.get_by_label("About").rect();
    let options = h.get_by_label("Options").rect();
    assert!(about.min.y >= options.max.y, "About is below Options: {about:?} {options:?}");
    assert!(about.max.y <= 900.0, "About is inside the window: {about:?}");
    // The menu is as tall as the window, so its footer is at the window's foot, not under Options.
    assert!(about.max.y > 820.0, "About is at the foot of the window: {about:?}");
    let discord = h.get_by_label("Discord community").rect();
    assert!(discord.max.y <= about.min.y + 1.0, "the community link is above About: {discord:?} {about:?}");
    assert!((about.min.x - options.min.x).abs() < 1.0 && about.width() > 80.0, "About spans the menu: {about:?}");
    assert!((about.min.x - options.min.x).abs() < 1.0, "in the same column: {about:?} {options:?}");
}

/// The side menu is production's rail: 200 pt wide (five rail columns, `LeastWidth::SideMenu`), its page rows about
/// 38 pt tall a tight gap apart. The footer's links are rows of the same place, so they read in the rail's white ink;
/// production's were a little shorter (32 pt), which the side menu place has no row for.
#[test]
fn the_side_menu_rows_are_production_s_rail_rows() {
    let h = file_page(new_app(), "home");
    let (info, recover) = (h.get_by_label("Info").rect(), h.get_by_label("Recover").rect());
    let about = h.get_by_label("About").rect();
    // The least width holds in the row beside the page: before, the row gave the menu only its widest name (~123 pt).
    assert!((190.0..=260.0).contains(&info.width()), "the menu is production's 200 pt rail: {info:?}");
    assert!((34.0..=44.0).contains(&info.height()), "a page row is a rail row: {info:?}");
    // v0.19.1's pitch was ~42 pt for 38 pt rows: the rows are a little apart, not touching and not far apart.
    let gap = recover.min.y - info.max.y;
    assert!((1.0..=8.0).contains(&gap), "the rows have a small gap between them: {info:?} {recover:?}");
    assert!(about.height() <= info.height() + 1.0, "the footer link is no taller than a page row: {info:?} {about:?}");
}

/// A refused Word XML export (the typed name's `.xml` twin already exists) is said on the Export
/// page itself: Backstage hides the status bar, so the person would otherwise see nothing.
#[test]
fn export_refusal_shows_on_the_export_page() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-export-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    let mut h = file_page(a, "export");
    let err = h.state_mut().finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "still on the Export page");
    assert!(err.contains("letter.xml already exists"), "{err}");
    h.get_by_label(err.as_str());
    assert_eq!(std::fs::read_to_string(dir.join("letter.xml")).unwrap(), "taken", "nothing replaced");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A refused Word XML export (the typed name's `.xml` twin already exists) is said on the Print
/// page itself: Backstage hides the status bar, so the person would otherwise see nothing.
#[test]
fn export_refusal_shows_on_the_print_page() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-print-export-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    let mut h = file_page(a, "print");
    let err = h.state_mut().finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "still on the Print page");
    assert!(err.contains("letter.xml already exists"), "{err}");
    h.get_by_label(err.as_str());
    assert_eq!(std::fs::read_to_string(dir.join("letter.xml")).unwrap(), "taken", "nothing replaced");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancelled export dialog drops an earlier refusal: it is not news any more.
#[test]
fn cancelling_an_export_clears_its_page_error() {
    let mut a = new_app();
    a.export_error = "old refusal".into();
    a.finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, None).unwrap();
    assert!(a.export_error.is_empty());
}

/// The export error belongs to the window that refused the export: another window running a
/// frame outside Backstage must not erase it while this one still shows the Export page.
#[test]
fn export_error_belongs_to_its_window() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-export-two-windows-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    a.run("ui.backstage", json!({"value": true, "page": "export"})).unwrap();
    // Window A (this one) is refused; window B is another window's state, outside Backstage.
    let mut b = crate::window_ui::WindowUi::new(a.session.document_id());
    let err = a.finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    assert_eq!(a.export_error, err);
    // B's frame: swap its state in, run frames outside Backstage, swap back.
    a.swap_window(&mut b);
    assert!(!a.ui.backstage && a.export_error.is_empty(), "B has its own, empty, error");
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.state_mut().swap_window(&mut b);
    assert!(h.state().ui.backstage, "A is still on the Export page");
    assert_eq!(h.state().export_error, err, "B's frames left A's message alone");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A File page's title is production's 26 pt, well above its section headings: the display role WordCraft's sizes
/// give it, not the suite's 38 pt brand title.
#[test]
fn a_file_pages_title_is_productions_size() {
    use craft::theme::{Appearance, Contrast, Mode, Size, TextSize, TypeRole};
    let sizes = new_app().root_env().sizes;
    let themes = craft::theme::builtins();
    let theme = themes.iter().find(|theme| theme.id.as_str() == craft::theme::SUITE_DEFAULT).unwrap();
    for size in [Size::Compact, Size::Comfortable] {
        let appearance = Appearance { mode: Mode::Light, contrast: Contrast::Standard, size, text_size: TextSize::default(), reduced_motion: false };
        let type_ = craft::theme::resolve_sized(theme, appearance, None, &sizes).tokens.typography;
        let (title, section) = (type_.get(TypeRole::Display), type_.get(TypeRole::Heading));
        assert!((title.size - 26.0).abs() < 0.5, "the page title is 26 pt in {size:?}: {title:?}");
        assert!(title.size > section.size + 6.0, "the title stands above a section heading: {title:?} over {section:?}");
    }
}

/// The template cards on File › Home and File › New use the portrait aspect of the active region,
/// and Home cards use card_zoom(1.0) so they do not stretch across the row (#7372, #7149 items 2-3).
#[test]
fn backstage_template_cards_aspect_and_zoom() {
    let mut letter_app = new_app();
    letter_app.session.system_region = wordcraft_geom::Region::from_tag("en-US");
    let (wide_us, high_us) = super::thumbs::page_aspect(&letter_app.session.region());
    assert_eq!((wide_us, high_us), (17, 22), "US region uses 17:22 (Letter) aspect");

    let mut a4_app = new_app();
    a4_app.session.system_region = wordcraft_geom::Region::from_tag("en-GB");
    let (wide_gb, high_gb) = super::thumbs::page_aspect(&a4_app.session.region());
    assert_eq!((wide_gb, high_gb), (70, 99), "GB region uses 70:99 (A4) aspect");

    // Home template cards: portrait and narrow (~150 pt wide, not stretched across the row)
    let h = file_page(new_app(), "home");
    let card = h.get_by_label("Blank document").rect();
    assert!(card.height() > card.width(), "Home template card is portrait: {card:?}");
    assert!(card.width() < 300.0, "card zoom keeps cards narrow instead of filling row: {card:?}");
}

/// File › Open presents the recent list without thumbnail letterboxing (#7372).
#[test]
fn file_open_recent_list_has_no_thumbnail_letterboxing() {
    let app = new_app();
    let h = file_page(app, "open");
    assert!(h.query_by_label("Browse…").is_some(), "Browse button exists");
    assert!(h.query_all_by_label("Recent").next().is_some(), "Recent section exists");
    assert!(h.query_by_label("Documents you open will show up here.").is_some(), "empty state message exists");

    let mut populated = new_app();
    populated.ui.recent = vec!["/tmp/sample.docx".into()];
    let h2 = file_page(populated, "open");
    let row = recent_row(&h2, "sample.docx").expect("recent row renders");
    assert!(row.rect().height() > 0.0, "recent row has non-zero height: {:?}", row.rect());
}

/// #2931: File › New › Blank document with a document open returns to the editor without
/// AccessKit losing the focused node; and so does Home's Blank document tile and Escape.
#[test]
fn blank_document_from_the_file_page_with_accessibility_on() {
    let work = || {
        let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Work")), Services::default());
        harness(a, egui::vec2(1440.0, 900.0))
    };
    for page in ["new", "home"] {
        // A fresh "Work" document each time, so each path must really make a blank one.
        let mut h = work();
        h.state_mut().run("ui.backstage", json!({"value": true, "page": page})).unwrap();
        h.run_steps(4);
        h.get_by_label("Blank document").click();
        h.run_steps(4);
        assert!(!h.state().ui.backstage, "{page}: Blank document returns to the editor");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "", "{page}: a new blank document");
        assert!(h.state().dialog_host.is_empty(), "{page}: nothing asks first");
    }
    let mut h = work();
    h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
    h.run_steps(4);
    h.get_by_label("Back").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "the Back button closes the File page");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Work", "Back keeps the document");
}

/// #3041: clicking the plain sidebar background next to the back arrow must not also close
/// the File page — only the button itself does (#2972, #3041).
#[test]
fn clicking_beside_the_back_arrow_does_not_close_the_file_page() {
    let a = new_app();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "File page opened");
    let back = h.get_by_label("Back").rect();
    // Well clear of the back button but still inside the side menu rail.
    let beside = egui::pos2(back.max.x + 50.0, back.center().y);
    h.event(egui::Event::PointerMoved(beside));
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(4);
    assert!(h.state().ui.backstage, "clicking beside the arrow leaves the File page open");
}

/// #7171: in a window too short for the settings column its scroll bar shows, and the buttons stop where the bar's lane
/// starts instead of running under it. The column also ends short of the preview.
#[test]
fn print_settings_buttons_stay_clear_of_the_bar_and_the_preview() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    a.run("ui.backstage", json!({"value": true, "page": "print"})).unwrap();
    let mut h = harness(a, egui::vec2(700.0, 500.0));
    h.run_steps(6);
    let column = h.query_all_by_label("Print").map(|n| n.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the settings column");
    let pane = h.query_all_by_label("Sheet 1 of 1").map(|n| n.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the preview");
    assert!(pane.min.x >= column.max.x + 8.0, "a gap between the column and the preview: {column:?} {pane:?}");
    for name in ["Save these pages as PDF…", "PDF document (*.pdf)"] {
        let button = h.get_by_label(name).rect();
        assert!(button.min.x >= column.min.x && button.max.x <= column.max.x - 4.0, "{name} leaves the bar's lane: {button:?} {column:?}");
    }
}

/// Helper: build a `WordApp` backed by an in-memory web recent-document store (mirroring
/// `wordcraft-web`'s IndexedDB store) and browser-style saves.
struct WebRecentFixture {
    stored: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<String, Vec<u8>>>>,
    events: std::rc::Rc<std::cell::RefCell<Vec<crate::RecentOpenEvent>>>,
    open_requests: std::rc::Rc<std::cell::RefCell<Vec<(u64, String)>>>,
    host_opens: std::rc::Rc<std::cell::RefCell<Vec<crate::HostOpen>>>,
    /// The page's `<app>:saved` answers, for this window only.
    host_saves: std::rc::Rc<std::cell::RefCell<Vec<crate::HostSaved>>>,
    live_recent_keys: std::rc::Rc<std::cell::RefCell<Option<std::collections::HashSet<String>>>>,
}

impl WebRecentFixture {
    fn new() -> Self {
        Self {
            stored: std::rc::Rc::new(std::cell::RefCell::new(std::collections::HashMap::new())),
            events: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            open_requests: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            host_opens: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            host_saves: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            live_recent_keys: std::rc::Rc::new(std::cell::RefCell::new(None)),
        }
    }

    /// Another window (a second GeoSuite tab) of the same browser: it shares this one's recent
    /// store, but the page answers its own saves.
    fn sibling(&self) -> Self {
        Self { stored: self.stored.clone(), ..Self::new() }
    }

    /// Build `Services` wired to this store; `auto_reply` delivers `Loaded`/`Missing` immediately
    /// on each `open_recent` call (set `false` to simulate delayed/out-of-order async replies).
    fn services(&self, auto_reply: bool) -> Services {
        let store_map = self.stored.clone();
        let forget_map = self.stored.clone();
        let rename_map = self.stored.clone();
        let clear_map = self.stored.clone();
        let open_map = self.stored.clone();
        let open_events = self.events.clone();
        let open_reqs = self.open_requests.clone();
        let take_events = self.events.clone();
        let take_host_opens = self.host_opens.clone();
        let take_host_saves = self.host_saves.clone();
        let live_keys = self.live_recent_keys.clone();
        Services {
            store_recent: Some(Box::new(move |path, bytes| {
                store_map.borrow_mut().insert(path.to_string(), bytes.to_vec());
            })),
            forget_recent: Some(Box::new(move |path| {
                forget_map.borrow_mut().remove(path);
            })),
            rename_recent: Some(Box::new(move |old, new| {
                let mut map = rename_map.borrow_mut();
                if let Some(bytes) = map.remove(old) {
                    map.insert(new.to_string(), bytes);
                } else {
                    map.remove(new);
                }
            })),
            clear_recent: Some(Box::new(move || {
                clear_map.borrow_mut().clear();
            })),
            open_recent: Some(Box::new(move |id, path| {
                open_reqs.borrow_mut().push((id, path.to_string()));
                if auto_reply {
                    let event = match open_map.borrow().get(path) {
                        Some(bytes) => crate::RecentOpenEvent::Loaded { id, path: path.to_string(), bytes: bytes.clone() },
                        None => crate::RecentOpenEvent::Missing { id, path: path.to_string() },
                    };
                    open_events.borrow_mut().push(event);
                }
            })),
            take_recent_events: Some(Box::new(move || std::mem::take(&mut *take_events.borrow_mut()))),
            reload_recent_keys: Some(Box::new(move || live_keys.borrow().clone().unwrap_or_default())),
            take_host_opens: Some(Box::new(move || std::mem::take(&mut *take_host_opens.borrow_mut()))),
            take_host_saves: Some(Box::new(move || std::mem::take(&mut *take_host_saves.borrow_mut()))),
            ..Services::default()
        }
    }

    fn app(&self, files: &Arc<ScriptedFiles>, auto_reply: bool) -> WordApp {
        let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
        WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), self.services(auto_reply)).with_host(Arc::new(host))
    }
}

fn docx_bytes(text: &str) -> Vec<u8> {
    let doc = wordcraft_doc::Document::from_text(text);
    wordcraft_engine::io::save_bytes("sample.docx", &doc).expect("serialize docx")
}

#[test]
fn web_recent_document_opens_from_file_home_and_updates_on_save() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(
        ScriptedFiles::answering([
            Picked::Saved { path: std::path::PathBuf::from("00-geosuite.docx"), file_type: None },
            Picked::Downloaded("00-geosuite.docx".into()),
        ])
        .in_browser(),
    );
    let mut a = fixture.app(&files, true);

    // 1. Open a document from bytes (like GeoSuite `wordcraft:open` or browser file picker).
    let initial = docx_bytes("Original from Drive");
    let b64 = wordcraft_engine::cmd::insert::base64_encode(&initial);
    a.run("file.open", json!({"path": "00-geosuite.docx", "data": b64})).unwrap();
    assert!(fixture.stored.borrow().contains_key("00-geosuite.docx"), "opening from bytes caches recent bytes");
    assert_eq!(a.ui.recent.first().map(String::as_str), Some("00-geosuite.docx"));

    // 2. Close the document so it is no longer open in the session (simulating a reload / new tab).
    a.run("file.close", json!({"force": true})).unwrap();
    assert!(a.session.find_open(std::path::Path::new("00-geosuite.docx")).is_none());

    // 3. Click the recent entry on File › Open through the real Backstage UI.
    let mut h = file_page(a, "open");
    recent_row(&h, "00-geosuite.docx").expect("recent row shown").click();
    h.run_steps(4);

    assert!(!h.state().ui.backstage, "reopening a web recent document closes Backstage");
    assert!(h.state().backstage_state.open_error.is_none(), "no open error");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Original from Drive");
    assert_eq!(h.state().session.path.as_deref(), Some(std::path::Path::new("00-geosuite.docx")));

    // 4. Edit and Save: first save of a recent-reopened doc must send `saveAs: true` so a host
    //    does not overwrite another tab's file; once settled, the second save sends `saveAs: false`
    //    and recent storage holds the updated bytes.
    h.state_mut().run("text.insert", json!({"text": " — edited"})).unwrap();
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
    assert!(files.requests()[0].save_as, "first save of recent-reopened doc asks host as Save As");

    h.state_mut().run("text.insert", json!({"text": " twice"})).unwrap();
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
    assert!(!files.requests()[1].save_as, "subsequent save after host settled uses plain Save");

    // 5. Close and reopen again: must reflect the latest saved edits.
    h.state_mut().run("file.close", json!({"force": true})).unwrap();
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "home"})).unwrap();
    h.run_steps(4);
    recent_row(&h, "00-geosuite.docx").expect("recent row on Home").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage);
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains("edited") && text.contains("twice"), "reopened doc carries latest saved text: {text:?}");
}

#[test]
fn web_recent_missing_document_stays_on_backstage_with_clear_error() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = fixture.app(&files, true);
    a.ui.recent = vec!["stale.docx".into()];

    let mut h = file_page(a, "open");
    recent_row(&h, "stale.docx").expect("stale row shown").click();
    h.run_steps(4);

    assert!(h.state().ui.backstage, "Backstage stays open when a web recent entry is missing");
    let err = h.state().backstage_state.open_error.as_deref().expect("open_error set");
    assert!(err.contains("isn't stored in this browser"), "clear user message, got: {err}");
    assert!(!err.contains("files are opened through the browser on the web"), "never shows raw wasm read error");
}

#[test]
fn web_recent_discards_stale_out_of_order_load_and_prunes_inventory() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = fixture.app(&files, false);
    a.ui.recent = vec!["first.docx".into(), "second.docx".into(), "ghost.docx".into()];
    fixture.stored.borrow_mut().insert("first.docx".into(), docx_bytes("First doc"));
    fixture.stored.borrow_mut().insert("second.docx".into(), docx_bytes("Second doc"));
    fixture.stored.borrow_mut().insert("orphan.docx".into(), docx_bytes("Orphan doc"));

    let mut h = file_page(a, "open");

    // Startup inventory drops uncached `ghost.docx` from Recent and collects orphaned `orphan.docx` from IndexedDB.
    fixture.events.borrow_mut().push(crate::RecentOpenEvent::Inventory(vec!["first.docx".into(), "second.docx".into(), "orphan.docx".into()]));
    h.run_steps(2);
    assert_eq!(h.state().ui.recent, vec!["first.docx", "second.docx"]);
    assert!(!fixture.stored.borrow().contains_key("orphan.docx"), "orphaned IDB blob absent from Recent is forgotten");

    // Click first.docx, then immediately click second.docx before first resolves.
    recent_row(&h, "first.docx").expect("first row").click();
    h.run_steps(1);
    recent_row(&h, "second.docx").expect("second row").click();
    h.run_steps(1);
    let reqs = fixture.open_requests.borrow().clone();
    assert_eq!(reqs.len(), 2);

    // Deliver first (stale) then second: only second must open.
    let first_bytes = fixture.stored.borrow()["first.docx"].clone();
    let second_bytes = fixture.stored.borrow()["second.docx"].clone();
    fixture.events.borrow_mut().push(crate::RecentOpenEvent::Loaded { id: reqs[0].0, path: "first.docx".into(), bytes: first_bytes });
    fixture.events.borrow_mut().push(crate::RecentOpenEvent::Loaded { id: reqs[1].0, path: "second.docx".into(), bytes: second_bytes });
    h.run_steps(3);

    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Second doc");
    assert_eq!(h.state().session.path.as_deref(), Some(std::path::Path::new("second.docx")));
}

#[test]
fn web_recent_already_open_switches_without_store_read_and_remove_clear_forget() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = fixture.app(&files, true);

    let alpha = docx_bytes("Alpha body");
    let beta = docx_bytes("Beta body");
    a.run("file.open", json!({"path": "alpha.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&alpha)})).unwrap();
    a.run("file.open", json!({"path": "beta.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&beta)})).unwrap();
    assert!(fixture.stored.borrow().contains_key("alpha.docx"));
    assert!(fixture.stored.borrow().contains_key("beta.docx"));

    // Clicking already-open alpha.docx switches synchronously without asking `open_recent`.
    let mut h = file_page(a, "open");
    recent_row(&h, "alpha.docx").expect("alpha row").click();
    h.run_steps(3);
    assert!(fixture.open_requests.borrow().is_empty(), "already-open doc does not hit IndexedDB");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha body");

    // ui.recentRemove forgets the single entry; ui.recentClear clears all.
    h.state_mut().run("ui.recentRemove", json!({"path": "beta.docx"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("beta.docx"));
    assert!(fixture.stored.borrow().contains_key("alpha.docx"));

    h.state_mut().run("ui.recentClear", json!({})).unwrap();
    assert!(fixture.stored.borrow().is_empty());
}

#[test]
fn web_recent_download_with_different_format_does_not_overwrite_original_entry() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::answering([Picked::Downloaded("report.odt".into())]).in_browser());
    let mut a = fixture.app(&files, true);

    let original = docx_bytes("Original docx body");
    a.run("file.open", json!({"path": "report.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&original)})).unwrap();
    assert_eq!(fixture.stored.borrow().get("report.docx").map(Vec::as_slice), Some(original.as_slice()));

    // Standalone browser Save As to another format returns `Picked::Downloaded` (`records_file() == false`):
    // it must not overwrite `"report.docx"` in IndexedDB with `.odt` bytes.
    a.run("text.insert", json!({"text": " modified"})).unwrap();
    a.run("file.saveAs", json!({"path": "report.odt"})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.run_steps(2);

    assert_eq!(fixture.stored.borrow().get("report.docx").map(Vec::as_slice), Some(original.as_slice()));
    h.state_mut().run("file.close", json!({"force": true})).unwrap();
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h.run_steps(4);
    recent_row(&h, "report.docx").expect("report row").click();
    h.run_steps(4);

    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Original docx body");
}

#[test]
fn web_recent_cancelled_password_prompt_does_not_mark_later_host_open_as_save_as() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::answering([Picked::Downloaded("secret.docx".into())]).in_browser());
    let mut a = fixture.app(&files, true);

    let locked = wordcraft_engine::io::save_bytes_with(
        "secret.docx",
        &wordcraft_doc::Document::from_text("Protected copy"),
        Some("sesame"),
        &Default::default(),
    )
    .expect("serialize encrypted docx");
    fixture.stored.borrow_mut().insert("secret.docx".into(), locked);
    a.ui.recent = vec!["secret.docx".into()];

    // Click protected recent doc, then cancel its password prompt.
    let mut h = file_page(a, "open");
    recent_row(&h, "secret.docx").expect("secret row").click();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("password")), "password prompt opened");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "password prompt closed after Cancel");

    // A later host `wordcraft:open` of `secret.docx` must cache its new bytes and save with `saveAs: false`.
    let fresh = docx_bytes("Fresh from host");
    h.state_mut().run("file.open", json!({"path": "secret.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&fresh)})).unwrap();
    assert_eq!(fixture.stored.borrow().get("secret.docx").map(Vec::as_slice), Some(fresh.as_slice()));
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
    assert!(!files.requests()[0].save_as, "host-opened doc after cancelled recent password prompt uses plain Save");
}

#[test]
fn web_recent_encrypt_forgets_prior_plaintext_and_refuses_unencrypted_formats() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(
        ScriptedFiles::answering([
            Picked::Saved { path: std::path::PathBuf::from("secret.rtf"), file_type: None },
            Picked::Downloaded("other.rtf".into()),
            Picked::Saved { path: std::path::PathBuf::from("secret.docx"), file_type: None },
            Picked::Cancelled,
        ])
        .in_browser(),
    );
    let mut a = fixture.app(&files, true);

    // 1. Open plaintext document from bytes: cached in IndexedDB.
    let plain = docx_bytes("Top secret body");
    a.run("file.open", json!({"path": "secret.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&plain)})).unwrap();
    assert!(fixture.stored.borrow().contains_key("secret.docx"));

    // 2. Encrypting immediately forgets prior plaintext bytes from IndexedDB.
    a.run("file.encrypt", json!({"password": "sesame"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("secret.docx"), "file.encrypt forgets prior plaintext");

    // 3. Saving an encrypted document in a non-encryptable format (.rtf) must NOT cache plaintext
    //    and must forget any stale entry under that name (both Saved and Downloaded).
    fixture.stored.borrow_mut().insert("secret.rtf".into(), b"stale rtf".to_vec());
    fixture.stored.borrow_mut().insert("other.rtf".into(), b"stale other".to_vec());
    a.run("file.saveAs", json!({"path": "secret.rtf"})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.run_steps(2);
    assert!(!fixture.stored.borrow().contains_key("secret.rtf"), "non-encryptable .rtf is never cached and stale copy forgotten");

    h.state_mut().run("file.saveAs", json!({"path": "other.rtf"})).unwrap();
    h.run_steps(2);
    assert!(!fixture.stored.borrow().contains_key("other.rtf"), "downloaded non-encryptable .rtf forgets stale copy");

    // 4. Saving in an encryptable format (.docx) caches the encrypted ciphertext (requires password).
    h.state_mut().run("file.saveAs", json!({"path": "secret.docx"})).unwrap();
    h.run_steps(2);
    let stored_bytes = fixture.stored.borrow().get("secret.docx").cloned().expect("encrypted .docx is cached");
    assert!(wordcraft_engine::io::open_bytes("secret.docx", &stored_bytes).is_err(), "cached .docx bytes are encrypted, not plaintext");
    let (unlocked, encrypted) = wordcraft_engine::io::open_bytes_with("secret.docx", &stored_bytes, Some("sesame")).expect("opens with password");
    assert!(encrypted, "stored .docx is password-protected");
    assert_eq!(unlocked.plain_text(wordcraft_doc::StoryRef::Body), "Top secret body");

    // 5. Inline `file.saveAs` with `password` on a plaintext document immediately forgets the old plaintext entry.
    let plain2 = docx_bytes("Second plaintext");
    h.state_mut().run("file.open", json!({"path": "plain2.docx", "data": wordcraft_engine::cmd::insert::base64_encode(&plain2)})).unwrap();
    assert!(fixture.stored.borrow().contains_key("plain2.docx"));
    h.state_mut().run("file.saveAs", json!({"path": "locked2.docx", "password": "sesame"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("plain2.docx"), "file.saveAs with password forgets prior plaintext");
}

#[test]
fn web_recent_rename_moves_cached_bytes_and_reopens() {
    let dir = std::env::temp_dir().join(format!("wordcraft-web-recent-rename-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let draft_path = dir.join("draft.docx");
    let final_path = dir.join("final.docx");
    let initial = docx_bytes("Renamed document body");
    std::fs::write(&draft_path, &initial).unwrap();
    let draft_str = draft_path.to_string_lossy().into_owned();
    let final_str = final_path.to_string_lossy().into_owned();

    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = fixture.app(&files, true);

    a.run("file.open", json!({"path": draft_str, "data": wordcraft_engine::cmd::insert::base64_encode(&initial)})).unwrap();
    assert!(fixture.stored.borrow().contains_key(&draft_str));

    // Rename moves cached bytes from `draft.docx` to `final.docx` and updates Recent.
    a.run("file.rename", json!({"name": "final"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key(&draft_str), "old key removed on rename");
    assert!(fixture.stored.borrow().contains_key(&final_str), "new key holds bytes after rename");
    assert_eq!(a.ui.recent.first().map(String::as_str), Some(final_str.as_str()));
    assert!(!a.ui.recent.contains(&draft_str));

    // Close and reopen `final.docx` from Backstage File › Open (via web recent storage, not disk).
    let _ = std::fs::remove_file(&final_path);
    a.run("file.close", json!({"force": true})).unwrap();
    let mut h = file_page(a, "open");
    recent_row(&h, "final.docx").expect("renamed recent row shown").click();
    h.run_steps(4);

    assert!(!h.state().ui.backstage, "renamed recent document reopens cleanly");
    assert!(h.state().backstage_state.open_error.is_none());
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Renamed document body");
    assert_eq!(h.state().session.path.as_deref(), Some(final_path.as_path()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_recent_same_name_host_files_keep_distinct_entries_and_reopen_after_reload() {
    let fixture = WebRecentFixture::new();
    let alpha = docx_bytes("Alpha body from synthetic-1");
    let beta = docx_bytes("Beta body from synthetic-2");

    // Tab 1 opens Drive file synthetic-1 (`Same name.docx`) via `<app>:open`.
    let files1 = Arc::new(ScriptedFiles::new().in_browser());
    let mut h1 = harness(fixture.app(&files1, true), egui::vec2(1440.0, 900.0));
    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-1".into()),
        bytes: Arc::from(alpha.as_slice()),
    });
    h1.run_steps(3);
    assert_eq!(h1.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha body from synthetic-1");
    assert_eq!(h1.state().session.path.as_deref(), Some(std::path::Path::new("Same name.docx")));

    // Open second Drive file synthetic-2 with the exact same display filename.
    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-2".into()),
        bytes: Arc::from(beta.as_slice()),
    });
    h1.run_steps(3);
    assert_eq!(h1.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Beta body from synthetic-2");
    assert_eq!(h1.state().session.path.as_deref(), Some(std::path::Path::new("Same name.docx")));

    // Both files must be stored separately under their Drive IDs with distinct bytes.
    {
        let stored = fixture.stored.borrow();
        assert_eq!(stored.get("drive:synthetic-1").map(Vec::as_slice), Some(alpha.as_slice()));
        assert_eq!(stored.get("drive:synthetic-2").map(Vec::as_slice), Some(beta.as_slice()));
        assert!(!stored.contains_key("Same name.docx"), "display filename must not overwrite Drive ID keys");
    }
    let saved_prefs_json = serde_json::to_string(&h1.state().prefs()).expect("serialize prefs");
    let reloaded_prefs: crate::prefs::Prefs = serde_json::from_str(&saved_prefs_json).expect("deserialize prefs");
    assert_eq!(reloaded_prefs.recent, vec!["drive:synthetic-2".to_string(), "drive:synthetic-1".to_string()]);
    assert_eq!(reloaded_prefs.recent_names.get("drive:synthetic-1").map(String::as_str), Some("Same name.docx"));
    assert_eq!(reloaded_prefs.recent_names.get("drive:synthetic-2").map(String::as_str), Some("Same name.docx"));
    drop(h1);

    // Simulate full page reload into a fresh session with persisted prefs and shared IndexedDB.
    let files2 =
        Arc::new(ScriptedFiles::answering([Picked::Saved { path: std::path::PathBuf::from("Same name.docx"), file_type: None }]).in_browser());
    let mut a2 = fixture.app(&files2, true);
    a2.apply_prefs(reloaded_prefs);
    let mut h2 = file_page(a2, "home");

    // Backstage renders both distinct entries using their display filename, never raw Drive IDs.
    let rows: Vec<_> = h2.query_all_by_label_contains("Same name.docx").collect();
    assert_eq!(rows.len(), 2, "two distinct same-name Recent rows must render");
    assert!(h2.query_by_label("drive:synthetic-1").is_none(), "raw Drive ID must not replace display filename");

    // Click row 0 (most recent: drive:synthetic-2) -> reopens Beta bytes.
    rows[0].click();
    h2.run_steps(4);
    assert!(!h2.state().ui.backstage, "first same-name Recent row reopens cleanly");
    assert!(h2.state().backstage_state.open_error.is_none());
    assert_eq!(h2.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Beta body from synthetic-2");
    assert_eq!(h2.state().session.path.as_deref(), Some(std::path::Path::new("Same name.docx")));

    // Open Backstage File › Open and click row 1 (drive:synthetic-1) -> reopens Alpha bytes
    // beside Beta rather than falsely matching the already-open same-name document.
    h2.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h2.run_steps(4);
    let open_rows: Vec<_> = h2.query_all_by_label_contains("Same name.docx").collect();
    assert_eq!(open_rows.len(), 2);
    open_rows[1].click();
    h2.run_steps(4);
    assert!(!h2.state().ui.backstage, "second same-name Recent row reopens cleanly");
    assert!(h2.state().backstage_state.open_error.is_none());
    assert_eq!(h2.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha body from synthetic-1");
    assert_eq!(h2.state().session.path.as_deref(), Some(std::path::Path::new("Same name.docx")));
    assert_eq!(h2.state().session.documents().len(), 2, "both same-name documents are open simultaneously");

    // Saving a Recent-reopened copy sends saveAs: true and never overwrites the Drive ID cache.
    h2.state_mut().run("text.insert", json!({"text": " [copy edit]"})).unwrap();
    h2.state_mut().run("file.save", json!({})).unwrap();
    h2.run_steps(3);
    let recorded = files2.requests();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].save_as, "Recent-reopened Drive document must save with saveAs: true");
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-1").map(Vec::as_slice), Some(alpha.as_slice()));
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-2").map(Vec::as_slice), Some(beta.as_slice()));
}

#[test]
fn web_recent_same_name_host_save_encrypt_and_remove_stay_isolated() {
    let fixture = WebRecentFixture::new();
    let files =
        Arc::new(ScriptedFiles::answering([Picked::Saved { path: std::path::PathBuf::from("Same name.docx"), file_type: None }]).in_browser());
    let alpha = docx_bytes("Alpha v1");
    let beta = docx_bytes("Beta v1");
    let mut h = harness(fixture.app(&files, true), egui::vec2(1440.0, 900.0));

    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-2".into()),
        bytes: Arc::from(beta.as_slice()),
    });
    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-1".into()),
        bytes: Arc::from(alpha.as_slice()),
    });
    h.run_steps(3);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha v1");

    // In-place save on host-opened synthetic-1 updates ONLY drive:synthetic-1.
    h.state_mut().run("text.insert", json!({"text": " updated"})).unwrap();
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(3);
    let recorded = files.requests();
    assert_eq!(recorded.len(), 1);
    assert!(!recorded[0].save_as, "host-opened Drive document saves in place with saveAs: false");
    let updated_alpha = fixture.stored.borrow().get("drive:synthetic-1").cloned().expect("synthetic-1 updated");
    let parsed = wordcraft_engine::io::open_bytes("Same name.docx", &updated_alpha).expect("valid docx");
    assert!(parsed.plain_text(wordcraft_doc::StoryRef::Body).contains("updated"));
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-2").map(Vec::as_slice), Some(beta.as_slice()));

    // Encrypting synthetic-1 forgets ONLY drive:synthetic-1, leaving synthetic-2 intact.
    h.state_mut().run("file.encrypt", json!({"password": "pw"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("drive:synthetic-1"));
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-2").map(Vec::as_slice), Some(beta.as_slice()));

    // Removing drive:synthetic-1 removes only that key and reports the display filename.
    h.state_mut().run("ui.recentRemove", json!({"path": "drive:synthetic-1"})).unwrap();
    assert_eq!(h.state().ui.recent, vec!["drive:synthetic-2".to_string()]);
    assert!(!h.state().ui.recent_names.contains_key("drive:synthetic-1"));
    assert_eq!(h.state().ui.recent_names.get("drive:synthetic-2").map(String::as_str), Some("Same name.docx"));
    let status = h.state().status_message().map(|m| m.text.as_str().to_string()).unwrap_or_default();
    assert!(status.contains("Same name.docx"), "status reports display filename, got {status:?}");
}

#[test]
fn web_recent_inventory_preserves_live_sibling_tab_keys() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let sibling_bytes = docx_bytes("From sibling tab");
    fixture.stored.borrow_mut().insert("drive:sibling".into(), sibling_bytes.clone());
    fixture.stored.borrow_mut().insert("drive:stale".into(), b"orphan".to_vec());
    *fixture.live_recent_keys.borrow_mut() = Some(["drive:sibling".to_string()].into_iter().collect());
    fixture.events.borrow_mut().push(crate::RecentOpenEvent::Inventory(vec!["drive:sibling".into(), "drive:stale".into()]));

    let mut h = harness(fixture.app(&files, true), egui::vec2(1440.0, 900.0));
    h.run_steps(3);

    assert_eq!(fixture.stored.borrow().get("drive:sibling").map(Vec::as_slice), Some(sibling_bytes.as_slice()));
    assert!(!fixture.stored.borrow().contains_key("drive:stale"), "genuinely orphaned key is pruned");
}

#[test]
fn web_recent_host_entry_put_back_after_clear_or_remove_keeps_display_name() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut h = harness(fixture.app(&files, true), egui::vec2(1440.0, 900.0));
    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-1".into()),
        bytes: Arc::from(docx_bytes("Alpha").as_slice()),
    });
    h.run_steps(3);
    assert_eq!(h.state().ui.recent, vec!["drive:synthetic-1".to_string()]);

    // Clear and Remove drop the entry with its name; the next command puts the open document back,
    // and the row it gets is named and reopens by the file name, not the raw Drive ID.
    for (command, params) in [("ui.recentClear", json!({})), ("ui.recentRemove", json!({"path": "drive:synthetic-1"}))] {
        h.state_mut().run(command, params).unwrap();
        assert!(h.state().ui.recent.is_empty(), "{command} takes the entry off");
        assert!(h.state().ui.recent_names.is_empty(), "{command} forgets its name");
        h.state_mut().run("text.insert", json!({"text": " edit"})).unwrap();
        assert_eq!(h.state().ui.recent, vec!["drive:synthetic-1".to_string()], "after {command}");
        assert_eq!(h.state().recent_row_name("drive:synthetic-1"), "Same name.docx", "after {command}");
        assert_eq!(h.state().recent_open_path("drive:synthetic-1"), "Same name.docx", "after {command}");
    }
}

#[test]
fn web_recent_compare_result_in_place_is_not_the_host_entry() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let alpha = docx_bytes("Alpha");
    let mut h = harness(fixture.app(&files, true), egui::vec2(1440.0, 900.0));
    fixture.host_opens.borrow_mut().push(crate::HostOpen {
        name: "Same name.docx".into(),
        source_id: Some("drive:synthetic-1".into()),
        bytes: Arc::from(alpha.as_slice()),
    });
    h.run_steps(3);
    assert!(h.state().find_open_recent("drive:synthetic-1").is_some());

    // Compare leaves an untitled result in place of the Drive document: it is no longer that file.
    h.state_mut().run("review.compare", json!({"text": "Beta", "showIn": "new"})).unwrap();
    assert!(h.state().session.path.is_none(), "the result is untitled");
    assert!(h.state().find_open_recent("drive:synthetic-1").is_none(), "the Recent entry does not switch to the untitled result");
    assert_eq!(h.state().current_recent_key(), None);

    // A password set on the result keeps the Drive file's cached bytes.
    h.state_mut().run("file.encrypt", json!({"password": "pw"})).unwrap();
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-1").map(Vec::as_slice), Some(alpha.as_slice()));
}

#[test]
fn web_recent_downloaded_save_of_reopened_host_entry_rebinds_to_its_file() {
    let fixture = WebRecentFixture::new();
    let files = Arc::new(ScriptedFiles::answering([Picked::Downloaded("Same name.docx".into())]).in_browser());
    let alpha = docx_bytes("Alpha");
    fixture.stored.borrow_mut().insert("drive:synthetic-1".into(), alpha.clone());
    let mut a = fixture.app(&files, true);
    a.ui.recent = vec!["drive:synthetic-1".into()];
    a.ui.recent_names.insert("drive:synthetic-1".into(), "Same name.docx".into());

    // A standalone page reopens the Drive entry from Recent; its first Save is a Save As download.
    let mut h = file_page(a, "open");
    recent_row(&h, "Same name.docx").expect("recent row shown").click();
    h.run_steps(4);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha");
    h.state_mut().run("text.insert", json!({"text": " edited"})).unwrap();
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
    assert!(files.requests()[0].save_as, "first save of a Recent-reopened document is a Save As");
    assert!(fixture.stored.borrow().contains_key("Same name.docx"), "the download is cached under its file name");

    // The document is that file now: a password forgets its plaintext there, not the Drive entry's.
    h.state_mut().run("file.encrypt", json!({"password": "pw"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("Same name.docx"), "no plaintext copy stays cached");
    assert_eq!(fixture.stored.borrow().get("drive:synthetic-1").map(Vec::as_slice), Some(alpha.as_slice()));
}

/// The `id` the hosted Save As of the active document posted, which the page's `saved` answers.
fn hosted_save_id(app: &WordApp) -> u64 {
    app.host_file_waits.get(&app.session.document_id()).map(|wait| wait.ticket).expect("a hosted Save As waits for the page's answer")
}

/// GeoSuite's New in Drive, in a tab that starts with Recent `prefs`: the blank document's first
/// save is `Document1.docx` with `saveAs: true`, which the page stores as a new Drive file. The
/// page's answer comes later ([`answer_saved`]); the saves after it write the same file.
fn new_in_drive(fixture: &WebRecentFixture, prefs: Option<crate::prefs::Prefs>) -> egui_kittest::Harness<'static, WordApp> {
    let files = Arc::new(
        ScriptedFiles::answering([
            Picked::Saved { path: std::path::PathBuf::from("Document1.docx"), file_type: None },
            Picked::Downloaded("Document1.docx".into()),
            Picked::Downloaded("Document1.docx".into()),
        ])
        .in_browser(),
    );
    let mut a = fixture.app(&files, true);
    if let Some(prefs) = prefs {
        a.apply_prefs(prefs);
    }
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
    assert!(files.requests()[0].save_as, "the blank's first save is a new file");
    assert_eq!(h.state().session.path.as_deref(), Some(std::path::Path::new("Document1.docx")));
    h
}

/// The page's `saved` answer to the active document's hosted Save As: it is stored in Drive file
/// `drive_id`, which the page names `drive_name`.
fn answer_saved(fixture: &WebRecentFixture, h: &mut egui_kittest::Harness<'static, WordApp>, drive_id: &str, drive_name: &str) {
    let ticket = hosted_save_id(h.state());
    fixture.host_saves.borrow_mut().push(crate::HostSaved { ticket, name: Some(drive_name.into()), source_id: Some(drive_id.into()) });
    h.run_steps(2);
}

fn write_and_save(h: &mut egui_kittest::Harness<'static, WordApp>, text: &str) {
    h.state_mut().run("text.insert", json!({ "text": text })).unwrap();
    h.state_mut().run("file.save", json!({})).unwrap();
    h.run_steps(2);
}

/// The body text of the document the recent store holds under `key`.
fn stored_text(fixture: &WebRecentFixture, key: &str) -> Option<String> {
    let bytes = fixture.stored.borrow().get(key).cloned()?;
    Some(wordcraft_engine::io::open_bytes("stored.docx", &bytes).expect("valid docx").plain_text(wordcraft_doc::StoryRef::Body))
}

/// GEOAPP-2213: every New in Drive document is `Document1.docx` to the app, so two of them shared
/// one Recent entry and the second overwrote the first. The page's answer names the Drive file
/// each is stored in; Recent keeps each under it, shows the page's name, and reopens it after a
/// reload.
#[test]
fn web_recent_new_documents_the_page_names_keep_their_own_entries_after_reload() {
    let first_tab = WebRecentFixture::new();
    let mut alpha = new_in_drive(&first_tab, None);
    answer_saved(&first_tab, &mut alpha, "drive:new-alpha", "Alpha.docx");
    write_and_save(&mut alpha, "Alpha body");
    let after_first = alpha.state().prefs();
    drop(alpha);

    // A second New in Drive in another tab, which starts with the first tab's Recent.
    let second_tab = first_tab.sibling();
    let mut bravo = new_in_drive(&second_tab, Some(after_first));
    answer_saved(&second_tab, &mut bravo, "drive:new-bravo", "Bravo.docx");
    write_and_save(&mut bravo, "Bravo body");
    let saved_prefs_json = serde_json::to_string(&bravo.state().prefs()).expect("serialize prefs");
    drop(bravo);

    let prefs: crate::prefs::Prefs = serde_json::from_str(&saved_prefs_json).expect("deserialize prefs");
    assert_eq!(prefs.recent, vec!["drive:new-bravo".to_string(), "drive:new-alpha".to_string()]);
    assert_eq!(prefs.recent_names.get("drive:new-alpha").map(String::as_str), Some("Alpha.docx"));
    assert_eq!(prefs.recent_names.get("drive:new-bravo").map(String::as_str), Some("Bravo.docx"));
    assert_eq!(stored_text(&first_tab, "drive:new-alpha").as_deref(), Some("Alpha body"));
    assert_eq!(stored_text(&first_tab, "drive:new-bravo").as_deref(), Some("Bravo body"));
    assert!(!first_tab.stored.borrow().contains_key("Document1.docx"), "nothing is left under the untitled name");

    // After a reload, each row is named for its Drive file and reopens that document's text.
    let reloaded = first_tab.sibling();
    let mut a = reloaded.app(&Arc::new(ScriptedFiles::new().in_browser()), true);
    a.apply_prefs(prefs);
    let mut h = file_page(a, "home");
    for (name, body) in [("Alpha.docx", "Alpha body"), ("Bravo.docx", "Bravo body")] {
        h.state_mut().run("ui.backstage", json!({"value": true, "page": "home"})).unwrap();
        h.run_steps(4);
        recent_row(&h, name).unwrap_or_else(|| panic!("a Recent row named {name}")).click();
        h.run_steps(4);
        assert!(!h.state().ui.backstage, "{name} reopens");
        assert!(h.state().backstage_state.open_error.is_none(), "{name} reopens without an error");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), body);
    }
}

/// GEOAPP-2213: the page answers once its Drive create finishes. By then the document may have
/// been saved again, and another tab's new document may have written the untitled entry the two
/// share: the entry the answer names gets this document's newest bytes, never the other tab's,
/// and keeps the page's name through later saves.
#[test]
fn web_recent_new_document_saved_before_the_page_names_its_file_keeps_its_own_bytes() {
    let first_tab = WebRecentFixture::new();
    let second_tab = first_tab.sibling();
    let mut alpha = new_in_drive(&first_tab, None);
    write_and_save(&mut alpha, "Alpha body");
    let mut bravo = new_in_drive(&second_tab, None);
    write_and_save(&mut bravo, "Bravo body");
    assert_eq!(stored_text(&first_tab, "Document1.docx").as_deref(), Some("Bravo body"), "both tabs wrote the untitled entry");

    answer_saved(&first_tab, &mut alpha, "drive:new-alpha", "Alpha.docx");
    answer_saved(&second_tab, &mut bravo, "drive:new-bravo", "Bravo.docx");
    assert_eq!(stored_text(&first_tab, "drive:new-alpha").as_deref(), Some("Alpha body"));
    assert_eq!(stored_text(&first_tab, "drive:new-bravo").as_deref(), Some("Bravo body"));
    assert!(!first_tab.stored.borrow().contains_key("Document1.docx"));
    assert_eq!(alpha.state().ui.recent, vec!["drive:new-alpha".to_string()]);

    write_and_save(&mut alpha, " again");
    assert_eq!(alpha.state().ui.recent, vec!["drive:new-alpha".to_string()]);
    assert_eq!(alpha.state().recent_row_name("drive:new-alpha"), "Alpha.docx");
    assert_eq!(stored_text(&first_tab, "drive:new-alpha").as_deref(), Some("Alpha body again"));
    assert_eq!(stored_text(&first_tab, "drive:new-bravo").as_deref(), Some("Bravo body"));
}

/// GEOAPP-2213: a password set before the page names the new document's Drive file drops the
/// plaintext the hosted Save As kept for that file, so the page's answer caches none of it.
#[test]
fn web_recent_new_document_encrypted_before_the_page_names_its_file_caches_no_plaintext() {
    let fixture = WebRecentFixture::new();
    let mut h = new_in_drive(&fixture, None);
    write_and_save(&mut h, "Secret body");
    assert_eq!(stored_text(&fixture, "Document1.docx").as_deref(), Some("Secret body"));

    h.state_mut().run("file.encrypt", json!({"password": "pw"})).unwrap();
    assert!(!fixture.stored.borrow().contains_key("Document1.docx"), "file.encrypt forgets the plaintext");
    answer_saved(&fixture, &mut h, "drive:new-secret", "Secret.docx");
    assert_eq!(h.state().ui.recent, vec!["drive:new-secret".to_string()]);
    assert_eq!(h.state().recent_row_name("drive:new-secret"), "Secret.docx");
    assert!(!fixture.stored.borrow().contains_key("drive:new-secret"), "no plaintext is cached under the Drive file");
    assert!(!fixture.stored.borrow().contains_key("Document1.docx"));
}

/// A page that stores the save without naming a file of its own (a local file, or a shell that
/// predates GEOAPP-2213) leaves the document's Recent entry under the document's name.
#[test]
fn web_recent_new_document_the_page_does_not_name_stays_under_its_own_name() {
    let fixture = WebRecentFixture::new();
    let mut h = new_in_drive(&fixture, None);
    let ticket = hosted_save_id(h.state());
    fixture.host_saves.borrow_mut().push(crate::HostSaved { ticket, name: None, source_id: None });
    h.run_steps(2);
    write_and_save(&mut h, "Local body");
    assert_eq!(h.state().ui.recent, vec!["Document1.docx".to_string()]);
    assert_eq!(stored_text(&fixture, "Document1.docx").as_deref(), Some("Local body"));
}
