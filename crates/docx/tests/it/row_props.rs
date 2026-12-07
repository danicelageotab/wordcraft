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

#[test]
fn explicit_row_off_markers_round_trip_on_rows_and_styles() {
    let trpr = r#"<w:cantSplit w:val="0"/><w:tblHeader w:val="0"/>"#;
    let styles = format!(r#"<w:style w:type="table" w:styleId="Contract"><w:name w:val="Contract"/><w:trPr>{trpr}</w:trPr></w:style>"#);
    let rows = format!("{}{}", row(trpr, "A"), row(trpr, "B"));
    let body =
        format!(r#"<w:tbl><w:tblPr><w:tblStyle w:val="Contract"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{rows}</w:tbl><w:p/>"#);
    let first = wordcraft_docx::read(&docx(&body, &styles)).unwrap();
    let out = wordcraft_docx::write(&first).unwrap();
    let doc_xml = part(&out, "word/document.xml");
    assert_eq!(doc_xml.matches(r#"<w:cantSplit w:val="0"/>"#).count(), 2, "{doc_xml}");
    assert_eq!(doc_xml.matches(r#"<w:tblHeader w:val="0"/>"#).count(), 2, "{doc_xml}");
    let styles_xml = part(&out, "word/styles.xml");
    let st = styles_xml.split(r#"w:styleId="Contract""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(st.contains(r#"<w:trPr><w:cantSplit w:val="0"/><w:tblHeader w:val="0"/></w:trPr>"#), "{st}");
    let back = wordcraft_docx::read(&out).unwrap();
    let tbl = back.body.iter().find_map(|b| b.as_table()).unwrap();
    for r in &tbl.rows {
        assert!(!r.props.cant_split && r.props.cant_split_off);
        assert!(!r.props.header && r.props.header_off);
    }
    let srow = back.styles.get("Contract").and_then(|s| s.table.as_ref()).and_then(|t| t.row.as_ref()).unwrap();
    assert!(!srow.cant_split && srow.cant_split_off);
    assert!(!srow.header && srow.header_off);
}

#[test]
fn unnamed_table_style_omits_w_name_on_round_trip() {
    let styles = concat!(
        r#"<w:style w:type="table" w:styleId="Table1"><w:tblPr><w:tblCellMar><w:top w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>"#,
        r#"<w:style w:type="table" w:styleId="NamedTable"><w:name w:val="Named Table"/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/></w:tblPr></w:style>"#,
    );
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Table1"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{}</w:tbl><w:p/>"#,
        row("", "A")
    );
    let first = wordcraft_docx::read(&docx(&body, styles)).unwrap();
    let unnamed = first.styles.get("Table1").unwrap();
    assert_eq!(unnamed.name, "Table1");
    assert!(unnamed.omit_name);
    let named = first.styles.get("NamedTable").unwrap();
    assert_eq!(named.name, "Named Table");
    assert!(!named.omit_name);

    let out = wordcraft_docx::write(&first).unwrap();
    let styles_xml = part(&out, "word/styles.xml");
    let t1 = styles_xml.split(r#"w:styleId="Table1""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(!t1.contains("<w:name"), "unnamed style must not gain <w:name>: {t1}");
    let nt = styles_xml.split(r#"w:styleId="NamedTable""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(nt.contains(r#"<w:name w:val="Named Table"/>"#), "named style keeps <w:name>: {nt}");

    let back = wordcraft_docx::read(&out).unwrap();
    assert!(back.styles.get("Table1").unwrap().omit_name);
    assert!(!back.styles.get("NamedTable").unwrap().omit_name);
}

/// GEOAPP-1816 extended synthetic acceptance matrix: conditional `w:tblStylePr/w:trPr` must
/// round-trip across (1) direct `w:trPr` + conditional `firstRow`/`band1Horz`, (2) conditional
/// `firstRow` with omitted `w:name`, and (3) conditional `firstRow`/`band1Horz` with ambient
/// `w:name="Normal Table"`.
#[test]
fn conditional_table_style_row_properties_synthetic_matrix() {
    use wordcraft_doc::styles::TablePart;

    // Case 1: Direct w:trPr + conditional firstRow (cantSplit + tblHeader) and band1Horz
    // (cantSplit), 57 rows, with pPr/rPr/trPr/tcPr schema-order check.
    let case1_styles = concat!(
        r#"<w:style w:type="table" w:styleId="DirectAndCond">"#,
        r#"<w:name w:val="DirectAndCond"/>"#,
        r#"<w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr>"#,
        r#"<w:trPr><w:cantSplit/></w:trPr>"#,
        r#"<w:tblStylePr w:type="firstRow">"#,
        r#"<w:pPr><w:jc w:val="center"/></w:pPr>"#,
        r#"<w:rPr><w:b/></w:rPr>"#,
        r#"<w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>"#,
        r#"<w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="D9E2F3"/></w:tcPr>"#,
        r#"</w:tblStylePr>"#,
        r#"<w:tblStylePr w:type="band1Horz">"#,
        r#"<w:trPr><w:cantSplit/></w:trPr>"#,
        r#"</w:tblStylePr>"#,
        r#"</w:style>"#,
    );
    let rows57: String = (0..57).map(|i| row("", &format!("Row {i}"))).collect();
    let body1 = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="DirectAndCond"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{rows57}</w:tbl><w:p/>"#
    );
    let d1 = wordcraft_docx::read(&docx(&body1, case1_styles)).unwrap();
    let out1 = wordcraft_docx::write(&d1).unwrap();
    let sxml1 = part(&out1, "word/styles.xml");
    let st1 = sxml1.split(r#"w:styleId="DirectAndCond""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(st1.contains(r#"<w:trPr><w:cantSplit/></w:trPr>"#), "direct w:trPr kept: {st1}");
    let fr1 = st1.split(r#"<w:tblStylePr w:type="firstRow">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(fr1.contains(r#"<w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>"#), "firstRow trPr kept: {fr1}");
    let pos = ["<w:pPr>", "<w:rPr>", "<w:trPr>", "<w:tcPr>"].map(|tag| fr1.find(tag).unwrap_or_else(|| panic!("{tag} missing: {fr1}")));
    assert!(pos.is_sorted(), "CT_TblStylePr child order pPr -> rPr -> trPr -> tcPr: {fr1}");
    let bh1 = st1.split(r#"<w:tblStylePr w:type="band1Horz">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(bh1.contains(r#"<w:trPr><w:cantSplit/></w:trPr>"#), "band1Horz trPr kept: {bh1}");
    let back1 = wordcraft_docx::read(&out1).unwrap();
    assert_eq!(back1.body.iter().find_map(|b| b.as_table()).unwrap().rows.len(), 57);
    let b1 = back1.styles.get("DirectAndCond").unwrap();
    assert!(b1.table.as_ref().and_then(|t| t.row.as_ref()).is_some_and(|r| r.cant_split));
    assert!(b1.table_part(TablePart::FirstRow).row.as_ref().is_some_and(|r| r.cant_split && r.header));
    assert!(b1.table_part(TablePart::Band1Horz).row.as_ref().is_some_and(|r| r.cant_split && !r.header));

    // Case 2: Conditional firstRow + omitted source w:name (no synthetic w:name added).
    let case2_styles = concat!(
        r#"<w:style w:type="table" w:styleId="Table1">"#,
        r#"<w:tblPr><w:tblCellMar><w:top w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr>"#,
        r#"<w:tblStylePr w:type="firstRow"><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr></w:tblStylePr>"#,
        r#"</w:style>"#,
    );
    let body2 = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Table1"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{}{}</w:tbl><w:p/>"#,
        row("", "Header"),
        row("", "Body"),
    );
    let d2 = wordcraft_docx::read(&docx(&body2, case2_styles)).unwrap();
    let out2 = wordcraft_docx::write(&d2).unwrap();
    let sxml2 = part(&out2, "word/styles.xml");
    let st2 = sxml2.split(r#"w:styleId="Table1""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(!st2.contains("<w:name"), "unnamed table style must not gain <w:name>: {st2}");
    let fr2 = st2.split(r#"<w:tblStylePr w:type="firstRow">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(fr2.contains(r#"<w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>"#), "firstRow trPr kept: {fr2}");
    let back2 = wordcraft_docx::read(&out2).unwrap();
    let b2 = back2.styles.get("Table1").unwrap();
    assert!(b2.omit_name);
    assert!(b2.table_part(TablePart::FirstRow).row.as_ref().is_some_and(|r| r.cant_split && r.header));

    // Case 3: Conditional firstRow + band1Horz + ambient w:name="Normal Table".
    let case3_styles = concat!(
        r#"<w:style w:type="table" w:styleId="TableNormal">"#,
        r#"<w:name w:val="Normal Table"/>"#,
        r#"<w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr>"#,
        r#"<w:tblStylePr w:type="firstRow"><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr></w:tblStylePr>"#,
        r#"<w:tblStylePr w:type="band1Horz"><w:trPr><w:cantSplit/><w:tblHeader w:val="0"/></w:trPr></w:tblStylePr>"#,
        r#"<w:tblStylePr w:type="wholeTable"><w:trPr><w:cantSplit w:val="0"/></w:trPr></w:tblStylePr>"#,
        r#"</w:style>"#,
    );
    let body3 = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableNormal"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>{}{}</w:tbl><w:p/>"#,
        row("", "Header"),
        row("", "Body"),
    );
    let d3 = wordcraft_docx::read(&docx(&body3, case3_styles)).unwrap();
    let out3 = wordcraft_docx::write(&d3).unwrap();
    let sxml3 = part(&out3, "word/styles.xml");
    let st3 = sxml3.split(r#"w:styleId="TableNormal""#).nth(1).and_then(|s| s.split("</w:style>").next()).unwrap();
    assert!(st3.contains(r#"<w:name w:val="Normal Table"/>"#), "ambient w:name retained: {st3}");
    let fr3 = st3.split(r#"<w:tblStylePr w:type="firstRow">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(fr3.contains(r#"<w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>"#), "firstRow trPr kept: {fr3}");
    let bh3 = st3.split(r#"<w:tblStylePr w:type="band1Horz">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(bh3.contains(r#"<w:trPr><w:cantSplit/><w:tblHeader w:val="0"/></w:trPr>"#), "band1Horz trPr kept: {bh3}");
    let wt3 = st3.split(r#"<w:tblStylePr w:type="wholeTable">"#).nth(1).and_then(|s| s.split("</w:tblStylePr>").next()).unwrap();
    assert!(wt3.contains(r#"<w:trPr><w:cantSplit w:val="0"/></w:trPr>"#), "wholeTable trPr kept: {wt3}");
    let back3 = wordcraft_docx::read(&out3).unwrap();
    let b3 = back3.styles.get("TableNormal").unwrap();
    assert!(!b3.omit_name && b3.name == "Normal Table");
    assert!(b3.table_part(TablePart::FirstRow).row.as_ref().is_some_and(|r| r.cant_split && r.header));
    assert!(b3.table_part(TablePart::Band1Horz).row.as_ref().is_some_and(|r| r.cant_split && r.header_off));
    assert!(b3.table_part(TablePart::WholeTable).row.as_ref().is_some_and(|r| r.cant_split_off));
}
