use super::*;

/// Three parts painted and saved in Bambu Studio (see the README beside it).
const REAL: &[u8] = include_bytes!("../../data/test_painted_3mf/bambu-studio.3mf");
const MODEL: &str = "3D/Objects/object_1.model";

fn id(object: &str) -> PartId {
    PartId {
        entry: MODEL.into(),
        object: object.into(),
    }
}

fn filament(slot: u16) -> State {
    State::filament(slot).unwrap()
}

fn entries(package: &[u8]) -> Vec<(String, String)> {
    let mut archive = open(package).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            (file.name().unwrap().into_owned(), text)
        })
        .collect()
}

fn zip_of(entries: &[(String, String)]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in entries {
        let options = zip::write::SimpleFileOptions::default();
        out.start_file(name, options).unwrap();
        out.write_all(text.as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// The real package with its model file run through `edit`.
fn edited(edit: impl Fn(&str) -> String) -> Vec<u8> {
    let mut files = entries(REAL);
    for (name, text) in &mut files {
        if name == MODEL {
            *text = edit(text);
        }
    }
    zip_of(&files)
}

/// What a tool that knows nothing of paint leaves behind.
fn without_paint(xml: &str) -> String {
    let mut out = String::new();
    for (i, piece) in xml.split(" paint_color=\"").enumerate() {
        out.push_str(if i == 0 {
            piece
        } else {
            piece.split_once('"').unwrap().1
        });
    }
    out
}

/// A package with one object, whose triangles are the given tags.
fn package(triangles: &str) -> Vec<u8> {
    let xml = format!(
        "\u{feff}<?xml version=\"1.0\"?><model><!-- <triangle v1=\"9\"/> --><resources>\
         <object id=\"1\"><mesh><triangles>{triangles}</triangles></mesh></object>\
         </resources></model>"
    );
    zip_of(&[(MODEL.into(), xml)])
}

#[test]
fn a_file_painted_in_bambu_studio_reads_whole() {
    let painted = Painted::read(REAL).unwrap();
    assert_eq!(
        painted.palette,
        ["#00793D", "#000000", "#CD1126", "#FEFEFE"]
    );
    let count = |object: &str| {
        let part = &painted.parts[&id(object)];
        (
            part.len(),
            part.iter().filter(|t| t.paint.is_some()).count(),
        )
    };
    assert_eq!(painted.parts.len(), 3);
    assert_eq!(count("3"), (108, 30));
    assert_eq!(count("4"), (28, 12));
    assert_eq!(count("9"), (340, 68));

    let part = &painted.parts[&id("9")];
    assert_eq!(part[6].corners, [0, 17, 20]);
    assert_eq!(part[6].paint, Some(Paint::solid(filament(4))));
    assert_eq!(painted.colour(filament(4)), Some("#FEFEFE"));
    assert_eq!(painted.colour(filament(5)), None);
    assert_eq!(painted.colour(State::UNPAINTED), None);

    // Counted from the file with a separate script.
    let pieces: Vec<State> = part
        .iter()
        .filter_map(|t| t.paint.as_ref())
        .flat_map(Paint::states)
        .collect();
    let of = |state| pieces.iter().filter(|s| **s == state).count();
    assert_eq!(of(State::UNPAINTED), 1312);
    assert_eq!(of(filament(4)), 863);
    assert_eq!(pieces.len(), 1312 + 863);

    // Part, then its build object, then nothing known.
    assert_eq!(painted.default_filament("10", "3"), Some(filament(2)));
    assert_eq!(painted.default_filament("10", "9"), Some(filament(4)));
    assert_eq!(painted.default_filament("10", "77"), Some(filament(1)));
    assert_eq!(painted.default_filament("77", "3"), None);
}

#[test]
fn paint_a_tool_dropped_comes_back_digit_for_digit() {
    let painted = Painted::read(REAL).unwrap();
    let untouched = painted.apply(REAL).unwrap();
    assert_eq!(untouched.stripped, []);
    assert_eq!(entries(&untouched.package), entries(REAL));

    let bare = edited(without_paint);
    assert!(!entries(&bare).iter().any(|(_, t)| t.contains(PAINT)));
    let back = painted.apply(&bare).unwrap();
    assert_eq!(back.stripped, []);
    assert_eq!(entries(&back.package), entries(REAL));
}

#[test]
fn a_moved_part_keeps_its_paint_and_its_new_shape() {
    let painted = Painted::read(REAL).unwrap();
    let moved = edited(|xml| without_paint(xml).replace("<vertex x=\"", "<vertex x=\"1"));
    let back = painted.apply(&moved).unwrap();
    assert_eq!(back.stripped, []);
    let xml = &entries(&back.package)[4].1;
    assert!(xml.contains("<vertex x=\"1") && !xml.contains("<vertex x=\"-"));
    assert_eq!(Painted::read(&back.package).unwrap().parts, painted.parts);
}

#[test]
fn a_remeshed_part_comes_out_unpainted_and_is_named() {
    let painted = Painted::read(REAL).unwrap();
    // Part 9 has one triangle fewer, and the tool left the old codes on it.
    let gone = "     <triangle v1=\"0\" v2=\"17\" v3=\"20\" paint_color=\"1C\"/>\n";
    let remeshed = edited(|xml| {
        assert_eq!(xml.matches(gone).count(), 1);
        xml.replace(gone, "")
    });
    let back = painted.apply(&remeshed).unwrap();
    assert_eq!(back.stripped, [id("9")]);
    let after = Painted::read(&back.package).unwrap();
    assert_eq!(after.parts[&id("9")].len(), 339);
    assert!(after.parts[&id("9")].iter().all(|t| t.paint.is_none()));
    assert_eq!(after.parts[&id("3")], painted.parts[&id("3")]);

    // The same count of triangles, with one turned round, is a new mesh too.
    let turned = edited(|xml| {
        xml.replace(
            "v1=\"0\" v2=\"17\" v3=\"20\"",
            "v1=\"17\" v2=\"20\" v3=\"0\"",
        )
    });
    assert_eq!(painted.apply(&turned).unwrap().stripped, [id("9")]);

    // So is an extra triangle after the ones that match.
    let last = "v1=\"278\" v2=\"277\" v3=\"25\"/>\n";
    let longer = edited(|xml| {
        assert_eq!(xml.matches(last).count(), 1);
        xml.replace(
            last,
            &format!("{last}<triangle v1=\"1\" v2=\"2\" v3=\"3\"/>\n"),
        )
    });
    let stripped = painted.apply(&longer).unwrap().stripped;
    assert_eq!(stripped, [id("9")]);

    // A part the edit removed lost its paint as well.
    let removed = edited(|xml| {
        let (before, rest) = xml.split_once("<object id=\"4\"").unwrap();
        format!("{before}{}", rest.split_once("</object>").unwrap().1)
    });
    assert_eq!(painted.apply(&removed).unwrap().stripped, [id("4")]);
}

#[test]
fn repainting_changes_only_the_paint() {
    let mut painted = Painted::read(REAL).unwrap();
    let part = painted.parts.get_mut(&id("3")).unwrap();
    for triangle in part {
        if let Some(paint) = &mut triangle.paint {
            paint.map(|_| filament(3));
        }
    }
    let after = painted.apply(REAL).unwrap().package;
    let (before, after) = (entries(REAL), entries(&after));
    assert_eq!(
        after[4].1.matches("paint_color=\"0C\"").count(),
        before[4].1.matches("paint_color=\"4\"").count() - 12,
    );
    assert_eq!(without_paint(&after[4].1), without_paint(&before[4].1));
    assert_eq!(after[..4], before[..4]);
}

#[test]
fn each_file_keeps_its_own_form_for_filament_17_and_up() {
    let tag = |code: &str| format!("<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"{code}\"/>");
    let slots = |codes: &[&str]| {
        let source = package(&codes.iter().map(|c| tag(c)).collect::<String>());
        let mut painted = Painted::read(&source).unwrap();
        let part = painted.parts.get_mut(&id("1")).unwrap();
        let slots: Vec<_> = part
            .iter()
            .map(|t| {
                t.paint
                    .as_ref()
                    .unwrap()
                    .states()
                    .next()
                    .unwrap()
                    .slot()
                    .unwrap()
            })
            .collect();
        for triangle in part {
            triangle.paint = Some(Paint::solid(filament(20)));
        }
        let xml = &entries(&painted.apply(&source).unwrap().package)[0].1;
        let first = xml.split("paint_color=\"").nth(1).unwrap();
        (slots, first.split('"').next().unwrap().to_string())
    };
    // None that high in the file yet: the form Bambu Studio can read back.
    assert_eq!(slots(&["4", "DC"]), (vec![1, 16], "2FC".into()));
    assert_eq!(slots(&["4", "EC", "0FC"]), (vec![1, 17, 18], "2FC".into()));
    assert_eq!(
        slots(&["4", "00EC", "01EC"]),
        (vec![1, 17, 18], "03EC".into())
    );
}

#[test]
fn a_tag_keeps_what_is_not_paint() {
    let source = package(
        "<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_seam=\"4\" pid='\"&amp;' paint_color='8'/>\
         <triangle paint_color=\"\" v1=\"0\" v2=\"1\" v3=\"2\"></triangle >",
    );
    let mut painted = Painted::read(&source).unwrap();
    let part = painted.parts.get_mut(&id("1")).unwrap();
    assert_eq!(part[1].paint, None);
    part[0].paint = None;
    part[1].paint = Some(Paint::solid(filament(1)));
    let after = painted.apply(&source).unwrap();
    assert_eq!(
        entries(&after.package),
        entries(&package(
            "<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_seam=\"4\" pid=\"&quot;&amp;\"/>\
             <triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"4\"></triangle >",
        ))
    );
}

#[test]
fn a_broken_package_is_an_error_that_names_the_place() {
    let bad = Painted::read(&package(
        "<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"43\"/>",
    ));
    assert_eq!(
        bad.unwrap_err(),
        "3D/Objects/object_1.model, object 1: the paint code is cut short"
    );
    assert!(Painted::read(b"not a zip").is_err());
    assert!(Painted::read(&package("<triangle v1=\"0\" v2=\"1\"/>")).is_err());

    // An attribute with no quotes, and a file cut off between two objects.
    let loose = "<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=4/>";
    assert!(Painted::read(&package(loose)).is_err());
    let short = edited(|xml| xml.split_inclusive("</object>").next().unwrap().to_string());
    assert!(Painted::read(&short).is_err());

    let painted = Painted::read(REAL).unwrap();
    let half = edited(|xml| xml[..xml.len() / 2].to_string());
    assert!(Painted::read(&half).is_err());
    assert!(painted.apply(&half).is_err());
}

#[test]
fn a_package_that_inflates_past_the_limit_is_refused() {
    let read = |name: &str| name.ends_with(".model") || name.ends_with("_settings.config");
    let all = entries(REAL);
    let sizes = all.iter().filter(|(name, _)| read(name));
    let total: usize = sizes.map(|(_, text)| text.len()).sum();
    assert!(Painted::read_within(REAL, total as u64).is_ok());
    assert!(Painted::read_within(REAL, total as u64 - 1).is_err());
}

#[test]
fn a_long_name_is_refused_because_every_part_repeats_it() {
    let object = |id: String| {
        let xml = format!("<model><object id=\"{id}\"></object></model>");
        Painted::read(&zip_of(&[(MODEL.into(), xml)]))
    };
    assert!(object("7".repeat(255)).is_ok());
    assert!(object("7".repeat(256)).is_err());
    let entry = format!("{}.model", "e".repeat(250));
    assert!(Painted::read(&zip_of(&[(entry, "<model/>".into())])).is_err());
}

#[test]
fn entries_that_share_bytes_are_refused() {
    let one = zip_of(&[
        ("a.txt".into(), "same".into()),
        ("b.txt".into(), "same".into()),
    ]);
    assert!(Painted::read(&one).is_ok());
    // Point the second directory entry at the first one's data.
    let mut two = one.clone();
    let second = two.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    two[second + 42..second + 46].copy_from_slice(&0u32.to_le_bytes());
    assert!(Painted::read(&two).unwrap_err().contains("overlap"));
}

#[test]
fn a_prefixed_file_reads_and_writes_the_same() {
    let prefixed = |paint: &str| {
        let xml = format!(
            "<m:model xmlns:m=\"core\"><m:object id=\"1\">\
             <m:triangle v1=\"0\" v2=\"1\" v3=\"2\"{paint}/></m:object></m:model>"
        );
        zip_of(&[(MODEL.into(), xml)])
    };
    let source = prefixed(" paint_color=\"8\"");
    let painted = Painted::read(&source).unwrap();
    assert_eq!(painted.parts[&id("1")].len(), 1);
    let back = painted.apply(&prefixed("")).unwrap();
    assert_eq!(entries(&back.package), entries(&source));
}

#[test]
fn a_code_both_forms_can_read_is_read_as_bambu_studio_writes_it() {
    let tag = "<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"441EC1\"/>";
    let painted = Painted::read(&package(tag)).unwrap();
    let paint = painted.parts[&id("1")][0].paint.clone().unwrap();
    let slots: Vec<_> = paint.states().filter_map(State::slot).collect();
    assert_eq!(slots, [17, 1, 1]);
}

#[test]
fn filament_0_means_the_same_as_the_object() {
    let config = "<config><object id=\"5\"><metadata key=\"extruder\" value=\"3\"/>\
                  <part id=\"1\"><metadata key=\"extruder\" value=\"0\"/></part>\
                  <part id=\"2\"><metadata key=\"extruder\" value=\"2\"/></part></object></config>";
    let painted = Painted::read(&zip_of(&[(PARTS_ENTRY.into(), config.into())])).unwrap();
    assert_eq!(painted.default_filament("5", "1"), Some(filament(3)));
    assert_eq!(painted.default_filament("5", "2"), Some(filament(2)));
}

#[test]
fn read_summary_reads_bambu_studio_paint_colors_and_counts() {
    let summary = Painted::read_summary(REAL).unwrap();
    assert!(summary.has_paint_color);
    assert!(!summary.has_slice_info);
    assert_eq!(summary.prediction_s, None);

    let by_index: BTreeMap<u16, &PaintedFilament> =
        summary.filaments.iter().map(|f| (f.index, f)).collect();
    assert!(by_index.contains_key(&1));
    assert!(by_index.contains_key(&2));
    assert!(by_index.contains_key(&4));
    assert_eq!(by_index[&1].color.as_deref(), Some("#00793D"));
    assert_eq!(by_index[&1].tool, 0);
    assert_eq!(by_index[&4].color.as_deref(), Some("#FEFEFE"));
    assert_eq!(by_index[&4].tool, 3);
    assert!(by_index[&4].painted_triangles > 0);
    assert!(by_index[&4].from_paint);
    assert!(!by_index[&4].from_slice_info);
}

#[test]
fn read_summary_merges_paint_color_and_slice_info_config() {
    let model = "<model><object id=\"1\"><mesh><triangles>\
                 <triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"4\"/>\
                 <triangle v1=\"0\" v2=\"2\" v3=\"3\" paint_color=\"8\"/>\
                 <triangle v1=\"0\" v2=\"3\" v3=\"1\" paint_color=\"4\"/>\
                 </triangles></mesh></object></model>";
    let settings = r##"{"filament_colour":["#112233","#445566","#778899"],"filament_type":["PLA","PETG","ABS"]}"##;
    let slice_info = r##"<?xml version="1.0" encoding="UTF-8"?>
        <config>
          <plate>
            <metadata key="index" value="1"/>
            <metadata key="prediction" value="3600"/>
            <filament id="1" type="PLA" color="#FF0000" used_g="12.5" used_m="4.2"/>
            <filament id="2" type="PETG" color="#00FF00" used_g="8.3" used_m="2.8"/>
          </plate>
        </config>"##;
    let pkg = zip_of(&[
        (MODEL.into(), model.into()),
        (PALETTE_ENTRY.into(), settings.into()),
        (SLICE_INFO_ENTRY.into(), slice_info.into()),
    ]);
    let summary = Painted::read_summary(&pkg).unwrap();
    assert!(summary.has_paint_color);
    assert!(summary.has_slice_info);
    assert_eq!(summary.prediction_s, Some(3600.0));
    assert_eq!(summary.filaments.len(), 2);

    let f1 = &summary.filaments[0];
    assert_eq!(f1.index, 1);
    assert_eq!(f1.tool, 0);
    assert_eq!(f1.color.as_deref(), Some("#FF0000"));
    assert_eq!(f1.material.as_deref(), Some("PLA"));
    assert_eq!(f1.used_g, Some(12.5));
    assert_eq!(f1.used_m, Some(4.2));
    assert_eq!(f1.painted_triangles, 2);
    assert!(f1.from_paint && f1.from_slice_info);

    let f2 = &summary.filaments[1];
    assert_eq!(f2.index, 2);
    assert_eq!(f2.tool, 1);
    assert_eq!(f2.color.as_deref(), Some("#00FF00"));
    assert_eq!(f2.material.as_deref(), Some("PETG"));
    assert_eq!(f2.used_g, Some(8.3));
    assert_eq!(f2.used_m, Some(2.8));
    assert_eq!(f2.painted_triangles, 1);
    assert!(f2.from_paint && f2.from_slice_info);

    let needs = summary.to_tool_needs();
    assert_eq!(needs.len(), 2);
    assert_eq!(needs[0].tool, 0);
    assert_eq!(needs[0].color.as_deref(), Some("#ff0000"));
    assert_eq!(needs[0].material.as_deref(), Some("PLA"));
    assert_eq!(needs[0].grams, Some(12.5));
    assert_eq!(needs[1].tool, 1);
    assert_eq!(needs[1].color.as_deref(), Some("#00ff00"));
    assert_eq!(needs[1].material.as_deref(), Some("PETG"));
}
