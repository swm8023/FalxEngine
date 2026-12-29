use super::*;

fn directions() -> GraphSource {
    let d = std::f32::consts::FRAC_1_SQRT_2;
    let positions = [
        ("Walk", 0., 0.45),
        ("Run", 0., 1.),
        ("Sprint", 0., 2.),
        ("FR", d, d),
        ("R", 1., 0.),
        ("BR", d, -d),
        ("B", 0., -1.),
        ("BL", -d, -d),
        ("L", -1., 0.),
        ("FL", -d, d),
    ];
    let mut src = single(json!({"kind":"clip","clip":"Walk"}));
    let template = src.clips[0].clone();
    src.clips.clear();
    let samples = positions
        .into_iter()
        .map(|(name, x, y)| {
            src.clips.push(Clip {
                name: name.into(),
                ..template.clone()
            });
            BlendPoint {
                x,
                y,
                clip: name.into(),
            }
        })
        .collect();
    src.states[0].pose = SourcePose::Blend2d {
        x: "speed".into(),
        y: "lateral".into(),
        samples,
    };
    src
}

fn weights(p: &Program, x: f32, y: f32) -> [f32; 10] {
    let mut machine = Machine::new(p);
    machine.set(p, "speed", Value::Float(x)).unwrap();
    machine.set(p, "lateral", Value::Float(y)).unwrap();
    let mut samples = Vec::new();
    machine.step(p, 0.125, &mut samples).unwrap();
    let mut weights = [0.; 10];
    for sample in samples {
        weights[sample.clip] += sample.weight;
    }
    close(weights.iter().sum::<f32>().into(), 1.);
    weights
}

#[test]
fn ten_directions_choose_neighbouring_gaits_and_mirror_left_right() {
    let p = Program::compile(directions()).unwrap();
    let right = weights(&p, 0.28, 0.92);
    // The previous sweep gave 39.6% to BR and less than 1% to Run.
    close(right[1].into(), 0.5680404);
    close(right[2].into(), 0.0359798);
    close(right[3].into(), 0.3959798);
    assert_eq!(right[5], 0.);
    assert_eq!(
        weights(&p, 0., 1.5),
        [0., 0.5, 0.5, 0., 0., 0., 0., 0., 0., 0.]
    );
    assert_eq!(weights(&p, 0., 5.)[2], 1.);
    for (x, y) in [
        (0.28, 0.92),
        (0.4, 0.3),
        (0.7, -0.6),
        (1.3, 0.2),
        (0.2, -0.95),
    ] {
        let right = weights(&p, x, y);
        let left = weights(&p, -x, y);
        for (i, mirror) in [0, 1, 2, 9, 8, 7, 6, 5, 4, 3].into_iter().enumerate() {
            close(right[i].into(), left[mirror].into());
        }
    }
}

#[test]
fn directional_blend_is_continuous_and_has_stable_snapshot_geometry() {
    let mut src = directions();
    let p = Program::compile(src.clone()).unwrap();
    let snapshot = Machine::new(&p).snapshot(&p);
    let triangles: Vec<[[f32; 2]; 3]> =
        serde_json::from_value(snapshot["triangles"].clone()).unwrap();
    assert_eq!(triangles.len(), 10);
    // Probe both sides of every interior edge and the hull, including collinear gaits.
    for triangle in triangles {
        for i in 0..3 {
            let [x, y] = triangle[i];
            let [u, v] = triangle[(i + 1) % 3];
            let mid = [(x + u) * 0.5, (y + v) * 0.5];
            let probe = |k: f32| weights(&p, mid[0] + k * (y - v), mid[1] + k * (u - x));
            for (a, b) in probe(-1e-6).into_iter().zip(probe(1e-6)) {
                assert!((a - b).abs() < 2e-5, "discontinuous edge at {mid:?}");
            }
        }
    }
    let SourcePose::Blend2d { samples, .. } = &mut src.states[0].pose else {
        unreachable!()
    };
    samples.reverse();
    let shuffled = Program::compile(src).unwrap();
    assert_eq!(
        Machine::new(&shuffled).snapshot(&shuffled)["triangles"],
        snapshot["triangles"]
    );
}
