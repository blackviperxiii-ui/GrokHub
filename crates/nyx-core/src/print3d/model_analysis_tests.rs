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

fn of(parts: &[Vec<Triangle>]) -> ModelAnalysis {
    measure(parts, 1, Some([220.0, 220.0, 250.0])).unwrap()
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
    assert_eq!(cube.joints, Joints::default());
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
            tightest_gap_mm: Some(0.3)
        }
    );
    let apart = [slab([10.0; 3], [0.0; 3]), slab([10.0; 3], [15.0, 0.0, 0.0])];
    assert_eq!(of(&apart).joints, Joints::default());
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
