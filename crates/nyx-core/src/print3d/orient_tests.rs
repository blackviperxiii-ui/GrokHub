use super::*;
type Tri = [[f64; 3]; 3];

fn brick(size: [f64; 3], offset: [f64; 3]) -> Vec<Tri> {
    let point = |i: usize| [0, 1, 2].map(|k| offset[k] + size[k] * ((i >> k) & 1) as f64);
    let mut tris = Vec::new();
    for [a, b, c, d] in [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ] {
        tris.extend([[a, b, c].map(point), [a, c, d].map(point)]);
    }
    tris
}
fn settings() -> Settings {
    Settings {
        bed: [200.; 3],
        layer: 0.2,
        angle: 45.,
        decorative: None,
    }
}
fn run(t: Vec<Tri>, s: &Settings) -> Preview {
    search(t.into_iter(), s, &|| false).unwrap()
}
#[test]
fn flat_cube_and_decorative() {
    let cube = brick([10.; 3], [0.; 3]);
    assert_eq!(run(cube.clone(), &settings()), Preview::Optimal);
    let Preview::Suggestions { options, .. } = run(
        cube,
        &Settings {
            decorative: Some([0., 0., -1.]),
            ..settings()
        },
    ) else {
        panic!()
    };
    assert!(options[0].rotation[2][2] < 0.);
}
#[test]
fn corner_and_tee() {
    let mut cube = brick([10.; 3], [0.; 3]);
    for [x, y, z] in cube.iter_mut().flatten() {
        (*x, *z) = ((*x + *z) * 0.5_f64.sqrt(), (*z - *x) * 0.5_f64.sqrt());
        (*y, *z) = ((*y + *z) * 0.5_f64.sqrt(), (*z - *y) * 0.5_f64.sqrt());
    }
    let mut tee = brick([4., 5., 12.], [0.; 3]);
    tee.extend(brick([24., 5., 4.], [-10., 0., 12.]));
    for (mesh, is_tee) in [(cube, false), (tee, true)] {
        let result = run(mesh.clone(), &settings());
        assert_eq!(result, run(mesh, &settings()));
        let Preview::Suggestions { options, current } = result else {
            panic!()
        };
        assert!(options[0].contact > current.contact);
        if is_tee {
            assert!(options[0].overhang < current.overhang);
        } else {
            assert!((options[0].contact - 100.).abs() < 0.001);
        }
    }
}
#[test]
fn bad_geometry_and_guards() {
    for t in [vec![], vec![[[0.; 3]; 3]], vec![[[f64::NAN; 3]; 3]]] {
        assert!(search(t.into_iter(), &settings(), &|| false).is_err());
    }
    let _ = run(vec![[[0.; 3], [0., 1., 0.], [1., 0., 0.]]], &settings());
    assert!(Preview::Protected.approved(0).is_err());
    assert!(preview(
        AnalysisSource {
            path: "missing.stl".into(),
            transform: None
        },
        &settings(),
        &|| false
    )
    .is_err());
}
#[test]
fn volume_and_yaw() {
    for bed in [[9.; 3], [12., 8., 11.]] {
        assert_eq!(
            run(brick([20.; 3], [0.; 3]), &Settings { bed, ..settings() }),
            Preview::NoFit
        );
    }
    let Preview::Suggestions { options, .. } = run(
        brick([20., 5., 3.], [0.; 3]),
        &Settings {
            bed: [5., 20., 3.],
            ..settings()
        },
    ) else {
        panic!()
    };
    assert_eq!(options[0].rotation[2], [0., 0., 1.]);
}

fn fixture(path: &std::path::Path, triangles: Vec<Tri>) {
    use std::fmt::Write;
    let mut text = String::from("solid part\n");
    for t in triangles {
        text.push_str("facet normal 0 0 0\nouter loop\n");
        for [x, y, z] in t {
            writeln!(text, "vertex {x} {y} {z}").unwrap();
        }
        text.push_str("endloop\nendfacet\n");
    }
    text.push_str("endsolid part\n");
    std::fs::write(path, text).unwrap();
}

#[test]
fn protected_hinge_cannot_be_applied() {
    let dir = crate::print3d::plate::Scratch::new().unwrap();
    let path = dir.0.join("hinge.stl");
    let mut hinge = brick([10.; 3], [0.; 3]);
    hinge.extend(brick([10.; 3], [10.3, 0., 0.]));
    fixture(&path, hinge);
    let result = preview(
        AnalysisSource {
            path,
            transform: None,
        },
        &settings(),
        &|| false,
    )
    .unwrap();
    assert_eq!(result, Preview::Protected);
    assert!(result.approved(0).is_err());
}

#[test]
fn offline_placements_preserve_stl_and_3mf() {
    let dir = crate::print3d::plate::Scratch::new().unwrap();
    let stl = dir.0.join("standing.stl");
    let package = dir.0.join("standing.3mf");
    fixture(&stl, brick([5., 10., 40.], [0.; 3]));
    crate::print3d::stl_to_3mf(&stl, &package).unwrap();
    for path in [stl, package] {
        let original = std::fs::read(&path).unwrap();
        let check = |transform| {
            preview(
                AnalysisSource {
                    path: path.clone(),
                    transform,
                },
                &settings(),
                &|| false,
            )
            .unwrap()
        };
        let before = check(None);
        let [a, b, c] = before.approved(0).unwrap().rotation;
        let matrix = [
            a[0], b[0], c[0], a[1], b[1], c[1], a[2], b[2], c[2], 0., 0., 0.,
        ]
        .map(f64::from);
        assert_eq!(check(Some(matrix)), Preview::Optimal);
        assert_eq!(check(None), before);
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
}
