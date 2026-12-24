use super::{plot::Plot, *};

fn pat(line: &str) -> Result<Pattern> {
    Pattern::parse(&format!("*自建\n{line}"), None, Some(1.))
}

fn rect(x: f64, y: f64, u: f64, v: f64) -> Vec<Point> {
    vec![[x, y], [u, y], [u, v], [x, v]]
}

fn draw(region: &Region, p: &Pattern) -> Result<Vec<Segment>> {
    let mut ink = Plot::default();
    let mut data = vec![];
    ink.draw(region, p, |s| {
        data.push(s);
        Ok(())
    })?;
    assert_eq!(ink.strokes + ink.dots, data.len());
    Ok(data)
}

#[test]
fn named_pat_units_shift_and_bad_siblings() -> Result<()> {
    let library = "\u{feff};%UNITS=INCH\r\n*破损\r\ninvalid\r\n *Bond 2, 中文, 说明 ;备注\r\n;%TYPE=MODEL\n-270, .5, 1.5, 2, -3, 0,-1,2,-.5 ; 局部错位\n0,0,0,0,1";
    assert!(Pattern::parse(library, None, None).is_err());
    let p = Pattern::parse(library, Some("bond 2"), None)?;
    assert_eq!(p.name(), "Bond 2");
    let pattern::Content::Pat { families, .. } = &p.content else {
        panic!("PAT 必须编译为线族");
    };
    assert_eq!(families.len(), 2);
    let line = &families[0];
    assert_eq!(line.direction, DVec2::Y);
    assert_eq!(line.origin, DVec2::new(0.5, 1.5) * 0.0254);
    assert_eq!(line.shift, -2. * 0.0254);
    assert_eq!(line.spacing, 3. * 0.0254);
    assert_eq!(line.marks[0], [0., 0.]);
    assert_eq!(line.marks[1], [0.0254, 3. * 0.0254]);
    assert_eq!(
        Pattern::parse(library, Some("Bond 2"), Some(2.))?.unit_m(),
        2.
    );
    assert_eq!(
        Pattern::parse("*小\n0,0,0,0,1", None, None)?.unit_m(),
        0.001
    );
    Ok(())
}

#[test]
fn invalid_and_unbounded_input_is_not_an_empty_drawing() -> Result<()> {
    for row in [
        "",
        "1,2,3,4",
        "0,0,0,0,0",
        "0,0,0,0,1,0,0",
        "0,0,0,0,1,-3",
        "0,0,NaN,0,1",
        "inf,0,0,0,1",
        "0,0,0,2,1,foo",
        "0,0,0,0,1,1e308,1e308",
    ] {
        assert!(pat(row).is_err(), "{row}");
    }
    let text = "*a\n0,0,0,0,1";
    for unit in [0., -1., f64::NAN, f64::INFINITY] {
        assert!(Pattern::parse(text, None, Some(unit)).is_err());
    }
    assert!(Pattern::parse(text, Some("absent"), None).is_err());
    assert!(Pattern::parse(&format!("{text}\n*A\n45,0,0,0,1"), Some("a"), None).is_err());
    assert!(Pattern::parse(&format!(";%UNITS=unknown\n{text}"), None, None).is_err());
    let area = vec![rect(-1., -1., 1., 1.)];
    for line in ["0,0,0,0,1e-12", "0,0,0,0,1,0,-1e-12", "0,0,1e40,0,1"] {
        assert!(draw(&area, &pat(line)?).is_err());
    }
    Ok(())
}

#[test]
fn even_odd_scanline_keeps_holes_and_concavity() -> Result<()> {
    let area = vec![rect(-3., -2., 3., 2.), rect(-1., -1., 1., 1.)];
    let got = draw(&area, &pat("0,0,.5,0,1")?)?;
    assert_eq!(
        got,
        vec![
            [[-3., -1.5], [3., -1.5]],
            [[-3., -0.5], [-1., -0.5]],
            [[1., -0.5], [3., -0.5]],
            [[-3., 0.5], [-1., 0.5]],
            [[1., 0.5], [3., 0.5]],
            [[-3., 1.5], [3., 1.5]],
        ]
    );
    let u = vec![vec![
        [0., 0.],
        [4., 0.],
        [4., 3.],
        [3., 3.],
        [3., 1.],
        [1., 1.],
        [1., 3.],
        [0., 3.],
    ]];
    assert_eq!(draw(&u, &pat("0,0,0,0,1")?)?.len(), 5);
    Ok(())
}

#[test]
fn signed_dashes_do_not_restart_at_a_hole_or_cropped_edge() -> Result<()> {
    let line = pat("0,0,0,0,2, 1.5,-0.5,0,-1")?;
    let area = vec![rect(-2., -1., 5., 1.), rect(-0.75, -0.5, 0.75, 0.5)];
    let marks = draw(&area, &line)?;
    assert_eq!(
        marks,
        vec![
            [[-2., 0.], [-1.5, 0.]],
            [[-1., 0.], [-1., 0.]],
            [[0.75, 0.], [1.5, 0.]],
            [[2., 0.], [2., 0.]],
            [[3., 0.], [4.5, 0.]],
        ]
    );
    let strip = draw(&vec![rect(0.75, -0.5, 5., 0.5)], &line)?;
    assert_eq!(&marks[2..], strip);
    Ok(())
}

#[test]
fn shift_is_parallel_to_vertical_lines_and_reverses_with_spacing() -> Result<()> {
    let area = vec![rect(-1.5, 0., 1.5, 2.)];
    let a = draw(&area, &pat("90,0,0,0.5,1,0,-2")?)?;
    let b = draw(&area, &pat("450,0,0,-0.5,-1,0,-2")?)?;
    assert_eq!(a, b);
    assert_eq!(a, vec![[[1., 1.5]; 2], [[0., 0.]; 2], [[-1., 0.5]; 2]]);
    Ok(())
}

#[test]
fn oblique_families_match_independent_rectangle_intersections() -> Result<()> {
    // 用独立的轴对齐参数区间求交，不复用行扫描与顶点排序。
    let area = vec![rect(-4., -2., 3., 3.)];
    for degrees in (-180..180).step_by(3) {
        let p = pat(&format!("{degrees},.111,.223,0,.27"))?;
        let ink = draw(&area, &p)?;
        let d = DVec2::from_angle(f64::from(degrees).to_radians());
        let mut reference = Vec::new();
        for row in -25..=25 {
            let c = DVec2::new(0.111, 0.223) + d.perp() * (f64::from(row) * 0.27);
            let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
            for (value, delta, min, max) in [(c.x, d.x, -4., 3.), (c.y, d.y, -2., 3.)] {
                if delta.abs() < 1e-14 {
                    if value < min || value > max {
                        hi = f64::NEG_INFINITY;
                    }
                } else {
                    let (a, b) = ((min - value) / delta, (max - value) / delta);
                    lo = lo.max(a.min(b));
                    hi = hi.min(a.max(b));
                }
            }
            if lo < hi {
                reference.push([c + lo * d, c + hi * d]);
            }
        }
        assert_eq!(ink.len(), reference.len(), "{degrees}");
        for (got, want) in ink
            .into_iter()
            .flatten()
            .zip(reference.into_iter().flatten())
        {
            assert!(
                DVec2::from(got).distance(want) < 1e-11,
                "{degrees}: {got:?} {want}"
            );
        }
    }
    Ok(())
}
