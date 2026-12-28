use std::io::Write;

use super::*;

fn packed(data: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(data).unwrap();
    z.finish().unwrap()
}

/// A PDF of `objects`, each its number, its dictionary and maybe its stream
/// (packed).
fn pdf(objects: &[(u32, &str, Option<&str>)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    for (id, dict, stream) in objects {
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        match stream {
            None => out.extend_from_slice(dict.as_bytes()),
            Some(text) => {
                let data = packed(text.as_bytes());
                let head = format!("<<{dict} /Filter /FlateDecode /Length {}>>", data.len());
                out.extend_from_slice(head.as_bytes());
                out.extend_from_slice(b"\nstream\r\n");
                out.extend_from_slice(&data);
                out.extend_from_slice(b"\nendstream");
            }
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    out.extend_from_slice(b"trailer <</Root 1 0 R>>\n%%EOF\n");
    out
}

const CATALOG: (u32, &str, Option<&str>) = (1, "<</Type /Catalog /Pages 2 0 R>>", None);
const ONE_PAGE: (u32, &str, Option<&str>) = (2, "<</Type /Pages /Kids [3 0 R] /Count 1>>", None);
const PAGE: (u32, &str, Option<&str>) = (
    3,
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>> /XObject <</X 6 0 R>>>>>>",
    None,
);
/// Every letter from the space to `z` is half the letter size wide.
fn half_wide(extra: &str) -> String {
    let widths = "500 ".repeat(91);
    format!("<</Type /Font /Subtype /TrueType {extra} /FirstChar 32 /Widths [{widths}]>>")
}

fn one_page(content: &str, font: &str) -> Vec<u8> {
    pdf(&[
        CATALOG,
        ONE_PAGE,
        PAGE,
        (4, "", Some(content)),
        (5, font, None),
    ])
}

#[test]
fn a_packed_page_reads_with_its_words_and_lines() {
    let content = "BT /F1 10 Tf 72 700 Td [(Print) -300 (sp) 20 (eed)] TJ 0 -12 Td (is 300 mm/s \\(max\\).) Tj ET";
    let file = one_page(content, &half_wide("/Encoding /WinAnsiEncoding"));
    assert_eq!(
        pages(&file),
        Ok(vec!["Print speed\nis 300 mm/s (max).".to_string()])
    );
}

#[test]
fn a_word_drawn_in_two_moves_stays_one_word() {
    // "He" is 10 wide, so "llo" at 82 touches it and "you" at 100 does not.
    let content = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (He) Tj ET \
                   q 1 0 0 1 82 700 cm BT /F1 10 Tf (llo) Tj ET Q \
                   BT /F1 10 Tf 1 0 0 1 100 700 Tm (you) Tj ET";
    let file = one_page(content, &half_wide(""));
    assert_eq!(pages(&file), Ok(vec!["Hello you".to_string()]));
}

#[test]
fn a_two_byte_font_reads_through_its_unicode_table() {
    let table = "1 begincodespacerange <0000> <ffff> endcodespacerange \
                 2 beginbfchar <0003> <0020> <0010> <00660069> endbfchar \
                 2 beginbfrange <0024> <0026> <0041> <0030> <0031> [<00e9> <d83dde00>] endbfrange";
    let file = pdf(&[
        CATALOG,
        ONE_PAGE,
        PAGE,
        (4, "", Some("BT /F1 12 Tf <0024002500260003001000300031> Tj ET")),
        (
            5,
            "<</Type /Font /Subtype /Type0 /Encoding /Identity-H /DescendantFonts [7 0 R] /ToUnicode 8 0 R>>",
            None,
        ),
        (7, "<</Subtype /CIDFontType2 /DW 600>>", None),
        (8, "", Some(table)),
    ]);
    assert_eq!(pages(&file), Ok(vec!["ABC fié😀".to_string()]));
}

#[test]
fn an_encoding_s_own_glyph_names_are_used() {
    let font = half_wide("/Encoding <</Differences [65 /fi /quoteright 67 /eacute /uni0416]>>");
    let file = one_page("BT /F1 10 Tf (ABCDE) Tj ET", &font);
    assert_eq!(pages(&file), Ok(vec!["fi’e\u{301}ЖE".to_string()]));
}

#[test]
fn objects_packed_together_and_pages_in_tree_order_read() {
    // Objects 2, 3 and 9 sit in one packed stream; page 9 comes first.
    let two = "<</Kids [9 0 R 3 0 R] /Resources <</Font <</F1 5 0 R>>>>>> ";
    let three = "<</Type /Page /Contents [4 0 R 6 0 R]>> ";
    let nine = "<</Type /Page /Contents 7 0 R>>";
    let head = format!("2 0 3 {} 9 {} ", two.len(), two.len() + three.len());
    let pack = format!("/Type /ObjStm /N 3 /First {}", head.len());
    let body = format!("{head}{two}{three}{nine}");
    let font = half_wide("");
    let file = pdf(&[
        CATALOG,
        (4, "", Some("BT /F1 10 Tf (second) Tj")),
        (6, "", Some(" ( page) Tj ET")),
        (7, "", Some("BT /F1 10 Tf (first page) Tj ET")),
        (5, &font, None),
        (10, &pack, Some(&body)),
    ]);
    assert_eq!(
        pages(&file),
        Ok(vec!["first page".to_string(), "second page".to_string()])
    );
}

#[test]
fn a_newer_copy_of_an_object_wins() {
    let mut file = one_page("BT /F1 10 Tf (old words) Tj ET", &half_wide(""));
    file.extend(pdf(&[(4, "", Some("BT /F1 10 Tf (new words) Tj ET"))]));
    assert_eq!(pages(&file), Ok(vec!["new words".to_string()]));
}

#[test]
fn text_inside_a_form_reads_and_a_form_in_itself_ends() {
    let font = half_wide("");
    let file = pdf(&[
        CATALOG,
        ONE_PAGE,
        PAGE,
        (4, "", Some("/X Do")),
        (5, &font, None),
        (
            6,
            "/Subtype /Form",
            Some("BT /F1 10 Tf (stamp) Tj ET /X Do /X Do"),
        ),
    ]);
    let text = pages(&file).unwrap().remove(0);
    assert!(text.starts_with("stamp"), "{text}");
    assert!(text.len() <= TEXT_MAX);
}

#[test]
fn a_locked_a_scanned_and_another_file_each_say_so() {
    let words = "BT /F1 10 Tf (words) Tj ET";
    let mut locked = one_page(words, &half_wide(""));
    locked.extend_from_slice(b"trailer <</Root 1 0 R /Encrypt 9 0 R>>\n");
    assert_eq!(pages(&locked), Err(PdfError::Locked));
    let scanned = pdf(&[
        CATALOG,
        ONE_PAGE,
        PAGE,
        (4, "", Some("q 612 0 0 792 0 0 cm /X Do Q")),
        (
            6,
            "/Subtype /Image /Width 1 /Height 1",
            Some("(words here)"),
        ),
    ]);
    assert_eq!(pages(&scanned), Err(PdfError::NoText));
    assert_eq!(pages(b"plain (words) here"), Err(PdfError::NotPdf));
    assert!(is_pdf(b"\n%PDF-1.4"));
    // Text that only talks about PDFs stays text.
    assert!(!is_pdf(b"A PDF starts with %PDF-1.4"));
}

#[test]
fn a_page_loop_ends_and_damage_never_panics() {
    let looped = pdf(&[
        CATALOG,
        (2, "<</Kids [2 0 R 3 0 R 3 0 R]>>", None),
        PAGE,
        (4, "", Some("BT (once) Tj ET")),
    ]);
    assert_eq!(pages(&looped), Ok(vec!["once".to_string()]));
    let whole = one_page(
        "BT /F1 10 Tf [(a) -9 <62>] TJ BI /W 1 ID xx EI ET",
        &half_wide("/Encoding <</Differences [65 /fi]>>"),
    );
    for cut in 0..whole.len() {
        let _ = pages(&whole[..cut]);
        let mut hurt = whole.clone();
        hurt[cut] = b'<';
        let _ = pages(&hurt);
    }
}

#[test]
fn a_code_s_length_comes_from_the_font_not_its_unicode_table() {
    let table = "1 begincodespacerange <0000> <ffff> endcodespacerange \
                 1 beginbfrange <0001> <0003> <0058> endbfrange";
    let file = pdf(&[
        CATALOG,
        ONE_PAGE,
        PAGE,
        (4, "", Some("BT /F1 10 Tf <010203> Tj ET")),
        (5, &half_wide("/ToUnicode 8 0 R"), None),
        (8, "", Some(table)),
    ]);
    assert_eq!(pages(&file), Ok(vec!["XYZ".to_string()]));
}

/// Small files built to take forever: each stops at its allowance, here a
/// small one.
#[test]
fn hostile_files_end() {
    let unclosed = "1 0 obj [ trailer << ".repeat(20_000);
    let comment = "1 0 obj /A % ".repeat(20_000);
    let look_ahead = "1 0 obj 5 % ".repeat(20_000);
    let blanks = format!(
        "{}{}",
        "1 0 obj <</Length 999>> stream ".repeat(500),
        " ".repeat(200_000)
    );
    for body in [unclosed, comment, look_ahead, blanks] {
        assert_eq!(
            pages_within(format!("%PDF-1.4\n{body}").as_bytes(), 1 << 22),
            Err(PdfError::NoText)
        );
    }
    // Page folders that share one list of kids double at every level.
    let doubling = pdf(&[
        CATALOG,
        (2, "<</Kids 5 0 R>>", None),
        (5, "[<</Kids 5 0 R>> <</Kids 5 0 R>>]", None),
    ]);
    assert_eq!(pages_within(&doubling, 1 << 22), Err(PdfError::NoText));
    // One big stream that unpacks to nothing, used again and again.
    let again = format!("<</Type /Page /Contents [{}]>>", "4 0 R ".repeat(5_000));
    let nothing = "q".repeat(1 << 18);
    let mut reused = pdf(&[
        CATALOG,
        ONE_PAGE,
        (3, &again, None),
        (4, "", Some(&nothing)),
    ]);
    let at = find(&reused, b"/FlateDecode", 0).unwrap();
    reused.splice(at..at + 12, *b"[/Fl /AHx]  ");
    assert_eq!(pages_within(&reused, 1 << 22), Err(PdfError::NoText));
}

#[test]
fn a_pdf_past_its_allowance_says_the_rest_is_missing() {
    let words = format!("{}BT /F1 10 Tf (a page) Tj ET", " ".repeat(100_000));
    let file = pdf(&[
        CATALOG,
        (2, "<</Type /Pages /Kids [3 0 R 7 0 R] /Count 2>>", None),
        PAGE,
        (4, "", Some(&words)),
        (5, &half_wide(""), None),
        (7, "<</Type /Page /Contents 4 0 R>>", None),
    ]);
    let page = "a page".to_string();
    assert_eq!(pages(&file), Ok(vec![page.clone(), page.clone()]));
    assert_eq!(
        pages_within(&file, 150_000),
        Ok(vec![page, String::new(), CUT_NOTE.to_string()])
    );
}

#[test]
fn values_and_codes_past_the_limits_are_dropped() {
    let many = "0 ".repeat(1000);
    let mut lex = Lexer::new(many.as_bytes(), 0, 3);
    assert_eq!(lex.next(0), Some(Obj::Num(0.0)));
    let nested = format!("[[{many}] [{many}]]");
    let mut lex = Lexer::new(nested.as_bytes(), 0, 3);
    let kept = Obj::Arr(vec![Obj::Num(0.0), Obj::Num(0.0), Obj::Num(0.0)]);
    // The first inner list uses the room up, so neither list is kept.
    assert_eq!(lex.next(0), Some(Obj::Arr(vec![])));
    assert_eq!(Lexer::new(b"[0 0 0 0]", 0, 3).next(0), Some(kept));
}
