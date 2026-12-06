//! GEOAPP-1816: modifying an unnamed source style (`omit_name: true`) with an unchanged `name`
//! param (as the egui Modify Style dialogs always send) keeps `omit_name: true`; only an actual
//! rename clears it.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::{Document, Style, StyleKind};
use wordcraft_engine::Session;

fn run(s: &mut Session, id: &str, params: Value) {
    s.run(id, &params).unwrap_or_else(|e| panic!("{id}: {e}"));
}

#[test]
fn modify_style_preserves_omit_name_unless_renamed() {
    let mut s = Session::new(Document::new());
    {
        let sheet = Arc::make_mut(&mut s.doc.styles);
        sheet.upsert(Style { id: "Table1".into(), name: "Table1".into(), omit_name: true, kind: StyleKind::Table, ..Default::default() });
        sheet.upsert(Style {
            id: "UnnamedPara".into(),
            name: "UnnamedPara".into(),
            omit_name: true,
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
    }

    // Unchanged name on table.modifyStyle preserves omit_name.
    run(&mut s, "table.modifyStyle", json!({"style": "Table1", "name": "Table1", "bandSize": 2}));
    let t = s.doc.styles.get("Table1").unwrap();
    assert!(t.omit_name, "non-rename table.modifyStyle must keep omit_name");
    assert_eq!(t.name, "Table1");
    assert_eq!(t.table.as_ref().and_then(|p| p.band_size), Some(2));

    // Actual rename on table.modifyStyle clears omit_name.
    run(&mut s, "table.modifyStyle", json!({"style": "Table1", "name": "Renamed Table"}));
    let t = s.doc.styles.get("Table1").unwrap();
    assert!(!t.omit_name, "renaming via table.modifyStyle must clear omit_name");
    assert_eq!(t.name, "Renamed Table");

    // Unchanged name on styles.modify preserves omit_name.
    run(&mut s, "styles.modify", json!({"style": "UnnamedPara", "name": "UnnamedPara", "chr": {"bold": true}}));
    let p = s.doc.styles.get("UnnamedPara").unwrap();
    assert!(p.omit_name, "non-rename styles.modify must keep omit_name");
    assert_eq!(p.name, "UnnamedPara");
    assert_eq!(p.chr.bold, Some(true));

    // Actual rename on styles.modify clears omit_name.
    run(&mut s, "styles.modify", json!({"style": "UnnamedPara", "name": "Renamed Para"}));
    let p = s.doc.styles.get("UnnamedPara").unwrap();
    assert!(!p.omit_name, "renaming via styles.modify must clear omit_name");
    assert_eq!(p.name, "Renamed Para");
}
