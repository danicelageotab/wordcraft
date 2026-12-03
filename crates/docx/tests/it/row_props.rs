//! Row properties beyond height and header (`w:trPr`, ECMA-376 Part 1 §17.4.82): alignment,
//! hidden rows and cell spacing on a row, and a table style's own `w:trPr`. Fixtures are
//! hand-written from the spec.

const LIMITS: craft_zip::Limits = craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 };

fn docx(body: &str, styles: &str) -> Vec<u8> {
    let root = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let doc = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {ns}><w:body>{body}</w:body></w:document>"#);
    let styles = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles {ns}>{styles}</w:styles>"#);
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("_rels/.rels", root.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/document.xml", doc.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut z = craft_zip::Archive::open(bytes, LIMITS).unwrap();
    String::from_utf8(z.read(name, 16 << 20).unwrap().unwrap()).unwrap()
}

/// The `w:trPr` elements of `xml`, in order.
fn row_props(xml: &str) -> Vec<&str> {
    xml.split("<w:trPr>").skip(1).map(|s| s.split("</w:trPr>").next().unwrap()).collect()
}

fn row(props: &str, text: &str) -> String {
    format!(r#"<w:tr><w:trPr>{props}</w:trPr><w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc></w:tr>"#)
}

#[test]
fn row_alignment_hidden_and_cell_spacing_survive_a_save_on_every_row() {
    let props = [r#"<w:jc w:val="center"/>"#, "<w:hidden/>", r#"<w:tblCellSpacing w:w="40" w:type="dxa"/>"#];
    let rows: String = props.iter().zip(["A", "B", "C"]).map(|(p, t)| row(p, t)).collect();
    let body = format!(r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{rows}</w:tbl><w:p/>"#);
    let first = wordcraft_docx::read(&docx(&body, "")).unwrap();
    let out = wordcraft_docx::write(&first).unwrap();
    let xml = part(&out, "word/document.xml");
    let written = row_props(&xml);
    assert_eq!(written.len(), props.len(), "{xml}");
    for (w, p) in written.iter().zip(props) {
        assert!(w.contains(p), "row keeps {p}: {xml}");
    }
    let rows_of =
        |d: &wordcraft_doc::Document| d.body.iter().find_map(|b| b.as_table()).unwrap().rows.iter().map(|r| r.props.clone()).collect::<Vec<_>>();
    let back = wordcraft_docx::read(&out).unwrap();
    assert_eq!(rows_of(&back), rows_of(&first), "reading the saved file gives the same rows");
    assert!(rows_of(&first).iter().all(|r| *r != wordcraft_doc::props::RowProps::default()), "each row has its property in the model");
}

#[test]
fn a_table_styles_row_properties_survive_a_save() {
    let style_tr = r#"<w:cantSplit/><w:jc w:val="center"/>"#;
    let styles = format!(r#"<w:style w:type="table" w:styleId="Contract"><w:name w:val="Contract"/><w:trPr>{style_tr}</w:trPr></w:style>"#);
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Contract"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{}</w:tbl><w:p/>"#,
        row("", "A")
    );
    let d = wordcraft_docx::read(&docx(&body, &styles)).unwrap();
    let xml = part(&wordcraft_docx::write(&d).unwrap(), "word/styles.xml");
    let style = xml.split(r#"w:styleId="Contract""#).nth(1).and_then(|s| s.split("</w:style>").next()).expect("the style is saved");
    assert_eq!(row_props(style), [style_tr], "the style's w:trPr is saved as read: {style}");
}
