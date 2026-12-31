use super::*;

/// A solid made of cubes of `side` millimetres, as one closed mesh.
fn blocks(side: f64, cells: impl IntoIterator<Item = [i32; 3]>) -> Vec<Triangle> {
    let cells: std::collections::HashSet<[i32; 3]> = cells.into_iter().collect();
    let mut out = Vec::new();
    for cell in &cells {
        for axis in 0..3 {
            for up in [false, true] {
                let mut next = *cell;
                next[axis] += if up { 1 } else { -1 };
                if cells.contains(&next) {
                    continue;
                }
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let corner = |a: i32, b: i32| {
                    let mut p = *cell;
                    p[axis] += i32::from(up);
                    p[u] += a;
                    p[v] += b;
                    p.map(|n| f64::from(n) * side)
                };
                let [a, b, c, d] = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                out.extend(if up {
                    [[a, b, c], [a, c, d]]
                } else {
                    [[a, c, b], [a, d, c]]
                });
            }
        }
    }
    out
}

fn span(
    x: std::ops::Range<i32>,
    y: std::ops::Range<i32>,
    z: std::ops::Range<i32>,
) -> Vec<[i32; 3]> {
    x.flat_map(|x| {
        let z = z.clone();
        y.clone()
            .flat_map(move |y| z.clone().map(move |z| [x, y, z]))
    })
    .collect()
}

fn slab(size: Point, at: Point) -> Vec<Triangle> {
    blocks(1.0, [[0, 0, 0]])
        .into_iter()
        .map(|t| t.map(|p| [0, 1, 2].map(|i| p[i] * size[i] + at[i])))
        .collect()
}

/// A box whose top is shifted in +X, so the side faces slope.
fn sheared(size: Point, at: Point, shear_x: f64) -> Vec<Triangle> {
    slab(size, at)
        .into_iter()
        .map(|triangle| {
            triangle.map(|mut point| {
                let rise = if size[2] == 0.0 {
                    0.0
                } else {
                    (point[2] - at[2]) / size[2]
                };
                point[0] += shear_x * rise;
                point
            })
        })
        .collect()
}

/// A closed box whose faces are split into an `n` by `n` grid.
fn detailed_box(size: Point, at: Point, n: i32) -> Vec<Triangle> {
    let mut out = Vec::new();
    for axis in 0..3 {
        for up in [false, true] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            for i in 0..n {
                for j in 0..n {
                    let corner = |a: i32, b: i32| {
                        let mut point = at;
                        point[axis] += if up { size[axis] } else { 0.0 };
                        point[u] += size[u] * f64::from(a) / f64::from(n);
                        point[v] += size[v] * f64::from(b) / f64::from(n);
                        point
                    };
                    let [a, b, c, d] = [
                        corner(i, j),
                        corner(i + 1, j),
                        corner(i + 1, j + 1),
                        corner(i, j + 1),
                    ];
                    out.extend(if up {
                        [[a, b, c], [a, c, d]]
                    } else {
                        [[a, c, b], [a, d, c]]
                    });
                }
            }
        }
    }
    out
}

fn of(parts: &[Vec<Triangle>]) -> ModelAnalysis {
    measure_with(
        parts,
        1,
        Some([220.0, 220.0, 250.0]),
        layer1_clearance_mm(0.4, 5.0, 0.15),
    )
    .unwrap()
}

#[test]
fn a_cube_asks_for_nothing() {
    let cube = of(&[slab([20.0; 3], [5.0, 5.0, 0.0])]);
    assert_eq!(cube.size_mm, [20.0; 3]);
    assert_eq!(cube.fits_bed, Some(true));
    assert_eq!((cube.triangles, cube.bodies, cube.filaments), (12, 1, 1));
    assert_eq!(cube.overhangs, Overhangs::default());
    assert_eq!(cube.flat_undersides, FlatUndersides::default());
    assert_eq!(cube.bridges, Bridges::default());
    assert_eq!(cube.stance.contact_area_mm2, 400.0);
    assert_eq!(cube.stance.height_to_base, 1.0);
    assert_eq!(cube.thin, Thin::default());
    assert_eq!(
        cube.joints,
        Joints {
            print_in_place: false,
            tightest_gap_mm: None,
            bed_islands: 1,
            smallest_layer1_gap_mm: None,
            articulated: false,
        }
    );
}

#[test]
fn a_tall_pillar_stands_on_a_small_foot() {
    let pillar = of(&[
        slab([40.0, 40.0, 5.0], [50.0, 0.0, 0.0]),
        slab([4.0, 6.0, 60.0], [0.0; 3]),
    ]);
    assert_eq!(pillar.bodies, 2);
    assert_eq!(pillar.stance.contact_area_mm2, 1624.0);
    assert_eq!(pillar.stance.smallest_contact_mm2, 24.0);
    assert_eq!(pillar.stance.base_width_mm, 4.0);
    assert_eq!(pillar.stance.height_to_base, 15.0);
}

#[test]
fn a_cap_on_a_stem_has_a_flat_underside_to_support() {
    let mut cells = span(3..5, 3..5, 0..4);
    cells.extend(span(0..8, 0..8, 4..5));
    let cap = of(&[blocks(5.0, cells)]);
    assert_eq!(
        cap.overhangs.orientation,
        Some(Orientation {
            normal: [0., 0., 1.],
            turn_on_bed: false,
            reduction_pct: 100.,
        })
    );
    assert_eq!(cap.overhangs.steepest_deg, 90.0);
    assert_eq!(cap.overhangs.unsupported_area_mm2, 1500.0);
    assert_eq!(
        cap.flat_undersides,
        FlatUndersides {
            count: 1,
            area_mm2: 1500.0
        }
    );
    assert_eq!(cap.bridges, Bridges::default());
}

#[test]
fn a_short_bridge_holds_itself_and_a_long_one_does_not() {
    let gate = |gap: i32| {
        let mut cells = span(0..2, 0..2, 0..4);
        cells.extend(span(2 + gap..4 + gap, 0..2, 0..4));
        cells.extend(span(0..4 + gap, 0..2, 4..5));
        of(&[blocks(5.0, cells)])
    };
    let short = gate(2);
    assert_eq!(
        short.bridges,
        Bridges {
            count: 1,
            longest_mm: 10.0
        }
    );
    assert_eq!(short.overhangs.area_mm2, 100.0);
    assert_eq!(short.overhangs.unsupported_area_mm2, 0.0);
    assert_eq!(short.flat_undersides.count, 0);
    let long = gate(6);
    assert_eq!(
        long.bridges,
        Bridges {
            count: 1,
            longest_mm: 30.0
        }
    );
    assert_eq!(long.overhangs.unsupported_area_mm2, 300.0);

    // An arm held at one end only.
    let mut arm = span(0..2, 0..1, 0..4);
    arm.extend(span(0..8, 0..1, 4..5));
    let arm = of(&[blocks(5.0, arm)]);
    assert_eq!(arm.bridges, Bridges::default());
    assert_eq!(arm.overhangs.unsupported_area_mm2, 150.0);
}

#[test]
fn a_leaning_wall_is_as_steep_as_it_leans() {
    let leaning = |out: f64| {
        let shear = |p: Point| [p[0] + p[2] * out, p[1], p[2]];
        let wall = slab([10.0, 30.0, 10.0], [0.0; 3]);
        of(&[wall.into_iter().map(|t| t.map(shear)).collect()])
    };
    // 10 mm out over 10 mm up is 45 degrees, which prints.
    assert_eq!(leaning(1.0).overhangs, Overhangs::default());
    let steep = leaning(3f64.sqrt());
    assert_eq!(steep.overhangs.steepest_deg, 60.0);
    assert_eq!(steep.overhangs.unsupported_area_mm2, 600.0);
    assert_eq!(steep.flat_undersides.count, 0);
}

#[test]
fn thin_walls_pins_and_joints_are_measured() {
    let wall = of(&[slab([40.0, 0.4, 20.0], [0.0; 3])]);
    assert_eq!(wall.thin.thinnest_wall_mm, Some(0.4));
    assert_eq!(wall.thin.thinnest_pin_mm, None);
    let pin = of(&[slab([1.0, 1.2, 20.0], [0.0; 3])]);
    assert_eq!(pin.thin.thinnest_wall_mm, Some(1.0));
    assert_eq!(pin.thin.thinnest_pin_mm, Some(1.2));
    // A plate that is thin lying down is no thin wall.
    assert_eq!(
        of(&[slab([40.0, 40.0, 1.0], [0.0; 3])]).thin,
        Thin::default()
    );

    let hinge = [slab([10.0; 3], [0.0; 3]), slab([10.0; 3], [10.3, 0.0, 0.0])];
    let hinge = of(&hinge);
    assert_eq!(
        hinge.joints,
        Joints {
            print_in_place: true,
            tightest_gap_mm: Some(0.3),
            bed_islands: 2,
            smallest_layer1_gap_mm: Some(0.3),
            articulated: true,
        }
    );
    let apart = [slab([10.0; 3], [0.0; 3]), slab([10.0; 3], [25.0, 0.0, 0.0])];
    assert_eq!(
        of(&apart).joints,
        Joints {
            print_in_place: false,
            tightest_gap_mm: None,
            bed_islands: 2,
            smallest_layer1_gap_mm: Some(15.0),
            articulated: false,
        }
    );
}

/// Nested square frames with a tall post, 1.5 mm apart on the first layer.
fn nested_rings(gap: f64) -> Vec<Vec<Triangle>> {
    let wall = 2.0;
    let ring = |outer: f64, at: f64| {
        let mut part = Vec::new();
        part.extend(slab([outer, wall, 10.0], [at, at, 0.0]));
        part.extend(slab([outer, wall, 10.0], [at, at + outer - wall, 0.0]));
        part.extend(slab([wall, outer - 2.0 * wall, 10.0], [at, at + wall, 0.0]));
        part.extend(slab(
            [wall, outer - 2.0 * wall, 10.0],
            [at + outer - wall, at + wall, 0.0],
        ));
        part
    };
    let outer = 28.0;
    let mid_outer = outer - 2.0 * wall - 2.0 * gap;
    let inner_outer = mid_outer - 2.0 * wall - 2.0 * gap;
    let post = 4.0;
    let post_at = (outer - post) / 2.0;
    vec![
        ring(outer, 0.0),
        ring(mid_outer, wall + gap),
        ring(inner_outer, wall + gap + wall + gap),
        slab([post, post, 40.0], [post_at, post_at, 0.0]),
    ]
}

#[test]
fn nested_rings_with_wide_layer1_gaps_are_articulated() {
    let star = of(&nested_rings(1.5));
    assert_eq!(star.bodies, 4);
    assert!(!star.joints.print_in_place);
    assert_eq!(star.joints.bed_islands, 4);
    assert_eq!(star.joints.smallest_layer1_gap_mm, Some(1.5));
    assert!(star.joints.articulated);
    assert!(star.stance.contact_area_mm2 > 100.0);
    assert!(star.stance.smallest_contact_mm2 < 100.0);
}

#[test]
fn sloped_faces_keep_the_bed_level_gap() {
    // Bed footprints are 10 mm apart. The left box leans 12 mm, so its upper
    // edges reach into the right box's footprint if they are projected whole.
    let left = sheared([10.0, 10.0, 20.0], [0.0; 3], 12.0);
    let right = slab([10.0, 10.0, 20.0], [20.0, 0.0, 0.0]);
    let shape = of(&[left, right]);
    let gap = shape
        .joints
        .smallest_layer1_gap_mm
        .expect("both boxes sit on the bed");
    assert!(gap > 9.5, "first-layer gap {gap}");
    assert!(gap < 10.05, "first-layer gap {gap}");
    assert!(!shape.joints.articulated);
    assert!(!shape.joints.print_in_place);
}

#[test]
fn detailed_islands_still_report_the_bed_gap() {
    let started = std::time::Instant::now();
    let left = detailed_box([20.0, 20.0, 8.0], [0.0; 3], 36);
    let right = detailed_box([20.0, 20.0, 8.0], [35.0, 0.0, 0.0], 36);
    let shape = of(&[left, right]);
    let elapsed = started.elapsed();
    assert_eq!(shape.joints.bed_islands, 2);
    assert_eq!(shape.joints.smallest_layer1_gap_mm, Some(15.0));
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "island gap search took {elapsed:?}"
    );
}

#[test]
fn a_tight_layer1_gap_stays_under_the_fuse_limit() {
    let tight = of(&nested_rings(0.2));
    assert_eq!(tight.joints.smallest_layer1_gap_mm, Some(0.2));
    assert!(tight.joints.articulated);
    assert!(tight.joints.smallest_layer1_gap_mm.unwrap() < layer1_fuse_mm(0.4));
    assert!(tight.joints.smallest_layer1_gap_mm.unwrap() < layer1_expand_fuse_mm(0.5, 0.4));
}

#[test]
fn half_the_first_line_width_is_the_expand_fuse() {
    assert_eq!(layer1_expand_fuse_mm(0.5, 0.4), 0.5);
    assert_eq!(layer1_expand_fuse_mm(0.0, 0.4), layer1_fuse_mm(0.4));
    assert!(layer1_fuse_mm(0.4) >= 0.3);
    assert!(layer1_fuse_mm(0.4) < 0.31);
}

#[test]
fn files_are_read_where_they_stand_on_the_plate() {
    let dir = crate::print3d::plate::Scratch::new().unwrap();
    let stl = dir.0.join("part.stl");
    let mut text = String::from("solid part\n");
    for [a, b, c] in slab([10.0, 20.0, 230.0], [0.0; 3]) {
        text.push_str("facet normal 0 0 0\nouter loop\n");
        for p in [a, b, c] {
            text.push_str(&format!("vertex {} {} {}\n", p[0], p[1], p[2]));
        }
        text.push_str("endloop\nendfacet\n");
    }
    text.push_str("endsolid part\n");
    fs::write(&stl, text).unwrap();
    let bed = Some([220.0, 220.0, 250.0]);
    let file = |path: PathBuf, transform| [AnalysisSource { path, transform }];
    let standing = analyze(&file(stl.clone(), None), bed).unwrap();
    assert_eq!(standing.size_mm, [10.0, 20.0, 230.0]);
    assert_eq!(standing.fits_bed, Some(true));
    assert_eq!(standing.stance.height_to_base, 23.0);
    // On its side it is steady, and too long for the bed.
    let lying = [0.0, 0.0, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let lying = analyze(&file(stl.clone(), Some(lying)), bed).unwrap();
    assert_eq!(lying.size_mm, [230.0, 20.0, 10.0]);
    assert_eq!(lying.fits_bed, Some(false));

    let package = dir.0.join("part.3mf");
    crate::print3d::stl_to_3mf(&stl, &package).unwrap();
    let packed = analyze(&file(package, None), bed).unwrap();
    assert_eq!(packed.size_mm, [10.0, 20.0, 230.0]);
    assert_eq!((packed.bodies, packed.filaments), (1, 1));

    let missing = analyze(&file(dir.0.join("part.step"), None), bed);
    assert_eq!(
        missing.unwrap_err(),
        "Only STL, OBJ and 3MF files can be measured."
    );
}

#[test]
fn a_part_that_lies_on_another_does_not_hang() {
    let base = slab([60.0, 60.0, 2.0], [0.0; 3]);
    let inlay = |x: f64, z: f64| slab([40.0, 40.0, 1.0], [x, 10.0, z]);
    let on_top = of(&[base.clone(), inlay(10.0, 2.0)]);
    assert_eq!(on_top.overhangs, Overhangs::default());
    assert_eq!(on_top.flat_undersides, FlatUndersides::default());
    // Sunk into the base it is held as well.
    let sunk = of(&[base.clone(), inlay(10.0, 1.5)]);
    assert_eq!(sunk.overhangs, Overhangs::default());
    // Half a millimetre up it is not, and neither is what sticks out.
    let floating = of(&[base.clone(), inlay(10.0, 2.5)]);
    assert_eq!(floating.overhangs.unsupported_area_mm2, 1600.0);
    let past_the_edge = of(&[base, inlay(40.0, 2.0)]);
    let open = past_the_edge.overhangs.unsupported_area_mm2;
    assert!((740.0..860.0).contains(&open), "{open}");
}

#[test]
fn helper_parts_are_left_out_and_plates_count_one_by_one() {
    use std::io::Write;
    let dir = crate::print3d::plate::Scratch::new().unwrap();
    let path = dir.0.join("project.3mf");
    let cube = |id: u32, side: f64| {
        let mut xml = format!(r#"<object id="{id}" type="model"><mesh><vertices>"#);
        let faces = slab([side; 3], [0.0; 3]);
        for [x, y, z] in faces.iter().flatten() {
            xml.push_str(&format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#));
        }
        xml.push_str("</vertices><triangles>");
        for n in (0..faces.len()).map(|n| n * 3) {
            xml.push_str(&format!(
                r#"<triangle v1="{n}" v2="{}" v3="{}"/>"#,
                n + 1,
                n + 2
            ));
        }
        xml + "</triangles></mesh></object>"
    };
    let model = format!(
        r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{}{}<object id="3" type="model"><components><component objectid="1"/><component objectid="2" transform="1 0 0 0 1 0 0 0 1 0 0 50"/></components></object></resources><build><item objectid="3"/><item objectid="3" transform="1 0 0 0 1 0 0 0 1 400 0 0"/></build></model>"#,
        cube(1, 20.0),
        cube(2, 90.0),
    );
    let on = |copy: u32| {
        format!(
            r#"<plate><model_instance><metadata key="object_id" value="3"/><metadata key="instance_id" value="{copy}"/></model_instance></plate>"#
        )
    };
    let settings = format!(
        r#"<config><object id="3"><part id="1" subtype="normal_part"/><part id="2" subtype="modifier_part"/></object>{}{}</config>"#,
        on(0),
        on(1),
    );
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        ("3D/3dmodel.model", &model),
        ("Metadata/model_settings.config", &settings),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let source = AnalysisSource {
        path,
        transform: None,
    };
    let found = analyze(std::slice::from_ref(&source), Some([350.0; 3])).unwrap();
    assert_eq!(found.size_mm, [20.0; 3]);
    // Multi-plate 3MFs keep the selected (first) plate as the top-level summary.
    assert_eq!((found.fits_bed, found.bodies), (Some(true), 1));
    assert_eq!(found.overhangs, Overhangs::default());
    assert_eq!(found.stance.contact_area_mm2, 400.0);
    assert_eq!(found.per_plate.len(), 2);
    assert_eq!(found.per_plate[0].bodies, 1);
    assert_eq!(found.per_plate[1].bodies, 1);
    assert_eq!(found.per_plate[0].stance.contact_area_mm2, 400.0);
    assert_eq!(found.per_plate[1].stance.contact_area_mm2, 400.0);
}

#[test]
fn selected_plate_becomes_the_top_level_summary() {
    use std::io::Write;
    let dir = crate::print3d::plate::Scratch::new().unwrap();
    let path = dir.0.join("plates.3mf");
    let solid = |id: u32, size: [f64; 3]| {
        let faces = slab(size, [0.0; 3]);
        let mut xml = format!(r#"<object id="{id}" type="model"><mesh><vertices>"#);
        for [x, y, z] in faces.iter().flatten() {
            xml.push_str(&format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#));
        }
        xml.push_str("</vertices><triangles>");
        for n in (0..faces.len()).map(|n| n * 3) {
            xml.push_str(&format!(
                r#"<triangle v1="{n}" v2="{}" v3="{}"/>"#,
                n + 1,
                n + 2
            ));
        }
        xml + "</triangles></mesh></object>"
    };
    let model = format!(
        r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{}{}</resources><build><item objectid="1"/><item objectid="2"/></build></model>"#,
        solid(1, [20.0; 3]),
        solid(2, [360.0, 30.0, 10.0]),
    );
    let plate = |id: u32| {
        format!(
            r#"<plate><model_instance><metadata key="object_id" value="{id}"/><metadata key="instance_id" value="0"/></model_instance></plate>"#
        )
    };
    let settings = format!(
        r#"<config><object id="1"><part id="1" subtype="normal_part"/></object><object id="2"><part id="2" subtype="normal_part"/></object>{}{}</config>"#,
        plate(1),
        plate(2),
    );
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        ("3D/3dmodel.model", &model),
        ("Metadata/model_settings.config", &settings),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let source = AnalysisSource {
        path,
        transform: None,
    };
    let first = analyze(std::slice::from_ref(&source), Some([350.0; 3])).unwrap();
    assert_eq!(first.per_plate.len(), 2);
    assert_eq!(first.size_mm, [20.0; 3]);
    assert_eq!(first.fits_bed, Some(true));
    let second = analyze_with(
        std::slice::from_ref(&source),
        Some([350.0; 3]),
        layer1_clearance_mm(0.4, 5.0, 0.15),
        Some(1),
    )
    .unwrap();
    assert_eq!(second.per_plate.len(), 2);
    assert_eq!(second.size_mm, second.per_plate[1].size_mm);
    assert_eq!(second.size_mm, [360.0, 30.0, 10.0]);
    assert_eq!(second.fits_bed, Some(false));
    assert_eq!(second.fits_bed_rotated, Some(true));
    assert_ne!(second.size_mm, first.size_mm);
}

#[test]
fn floating_bodies_sit_above_the_bed() {
    let base = slab([40.0, 40.0, 2.0], [0.0; 3]);
    let air = slab([10.0, 10.0, 5.0], [5.0, 5.0, 8.0]);
    let shape = of(&[base, air]);
    assert_eq!(shape.bodies, 2);
    assert_eq!(shape.floating_bodies, 1);
    let grounded = of(&[slab([20.0; 3], [0.0; 3])]);
    assert_eq!(grounded.floating_bodies, 0);
}

#[test]
fn open_edges_are_counted_and_do_not_flip_normals() {
    // A single triangle is an open shell (three open edges).
    let open = vec![[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]];
    let shape = of(&[open]);
    assert_eq!(shape.mesh_issues.open_edges, 3);
    assert_eq!(shape.mesh_issues.non_manifold_edges, 0);
    assert_eq!(shape.triangles, 1);
}

#[test]
fn a_long_bar_fits_when_rotated_on_the_bed() {
    let bar = of(&[slab([360.0, 30.0, 10.0], [0.0; 3])]);
    // Default test bed is 220×220×250 — too narrow without rotation.
    assert_eq!(bar.fits_bed, Some(false));
    // Even rotated, 360 mm exceeds 220.
    assert_eq!(bar.fits_bed_rotated, Some(false));
    let on_k2 = measure_with(
        &[slab([360.0, 30.0, 10.0], [0.0; 3])],
        1,
        Some([350.0, 350.0, 350.0]),
        layer1_clearance_mm(0.4, 5.0, 0.15),
    )
    .unwrap();
    assert_eq!(on_k2.fits_bed, Some(false));
    assert_eq!(on_k2.fits_bed_rotated, Some(true));
}

#[test]
fn orientation_respects_thresholds_volume_and_joints() {
    let arm = |length| {
        let mut cells = span(0..2, 0..1, 0..4);
        cells.extend(span(0..length, 0..1, 4..5));
        blocks(5.0, cells)
    };
    let short = of(&[arm(6)]);
    assert_eq!(short.overhangs.unsupported_area_mm2, 100.0);
    assert!(short.overhangs.orientation.is_none());
    for bed in [None, Some([20.; 3])] {
        let measured = measure_with(&[arm(8)], 1, bed, 1.2).unwrap();
        assert!(measured.overhangs.orientation.is_none());
    }
    let hinge = of(&[arm(8), slab([5.; 3], [0., 5.3, 0.])]);
    assert!(hinge.joints.print_in_place);
    assert!(hinge.overhangs.unsupported_area_mm2 > 100.);
    assert!(hinge.overhangs.orientation.is_none());

    // A half turn cannot fit. A quarter turn can put the long side upright.
    let turned = measure_with(&[arm(8)], 1, Some([25., 5., 40.]), 1.2).unwrap();
    let choice = turned.overhangs.orientation.unwrap();
    assert_eq!(choice.normal[0].abs(), 1.0);
    assert!(choice.reduction_pct >= 40.0);
    assert!(!choice.turn_on_bed);
    let narrow = measure_with(&[arm(8)], 1, Some([5., 25., 40.]), 1.2).unwrap();
    assert!(narrow.overhangs.orientation.unwrap().turn_on_bed);
}
