//! Интеграционные тесты 2D-скетчера: ограничения и численный решатель.

use qubite_cad::error::CadError;
use qubite_cad::sketch::{Constraint, Sketch};

/// Допуск проверки геометрии после решения, мм.
const TOL: f64 = 1e-6;

/// Координаты точки `i` (паникует, если индекса нет — так тест громче падает).
fn xy(s: &Sketch, i: usize) -> (f64, f64) {
    let p = s.point(i).expect("точка должна существовать");
    (p.x, p.y)
}

/// Длина линии по её концевым точкам.
fn line_len(s: &Sketch, line: usize) -> f64 {
    let l = s.line(line).expect("линия должна существовать");
    let a = s.point(l.p0).unwrap();
    let b = s.point(l.p1).unwrap();
    a.distance(b)
}

// --- 1. Distance ---------------------------------------------------------

#[test]
fn distance_between_two_points() {
    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    let b = s.add_point(3.0, 4.0); // стартовая длина 5, цель 10
    s.add_constraint(Constraint::Distance { a, b, d: 10.0 });

    let report = s.solve().expect("система совместна");

    let (pa, pb) = (s.point(a).unwrap(), s.point(b).unwrap());
    assert!(
        (pa.distance(pb) - 10.0).abs() <= TOL,
        "расстояние {} вместо 10",
        pa.distance(pb)
    );
    assert!(report.residual <= 1e-9, "остаток {}", report.residual);
    assert!(report.iterations > 0, "должна быть хотя бы одна итерация");
    // 4 параметра, 1 уравнение → 3 степени свободы.
    assert_eq!(report.dof, 3, "dof = {}", report.dof);
}

// --- 2. Horizontal -------------------------------------------------------

#[test]
fn horizontal_line_is_level() {
    let mut s = Sketch::new();
    let p0 = s.add_point(0.0, 0.0);
    let p1 = s.add_point(10.0, 5.0);
    let line = s.add_line(p0, p1);
    s.add_constraint(Constraint::Horizontal { line });

    let report = s.solve().expect("система совместна");

    let (a, b) = (s.point(p0).unwrap(), s.point(p1).unwrap());
    assert!((a.y - b.y).abs() <= TOL, "y0 = {}, y1 = {}", a.y, b.y);
    // X-координаты не были ограничены и не должны «уехать» (минимально-норменный шаг).
    assert!((a.x - 0.0).abs() <= TOL, "x0 сдвинулся: {}", a.x);
    assert!((b.x - 10.0).abs() <= TOL, "x1 сдвинулся: {}", b.x);
    assert!(report.residual <= 1e-9);
}

#[test]
fn vertical_line_is_upright() {
    let mut s = Sketch::new();
    let p0 = s.add_point(2.0, 0.0);
    let p1 = s.add_point(7.0, 10.0);
    let line = s.add_line(p0, p1);
    s.add_constraint(Constraint::Vertical { line });

    s.solve().expect("система совместна");

    let (a, b) = (s.point(p0).unwrap(), s.point(p1).unwrap());
    assert!((a.x - b.x).abs() <= TOL, "x0 = {}, x1 = {}", a.x, b.x);
    assert!((a.y - 0.0).abs() <= TOL && (b.y - 10.0).abs() <= TOL);
}

// --- 3. Квадрат из четырёх линий ----------------------------------------

#[test]
fn square_from_four_lines() {
    let mut s = Sketch::new();

    // Четыре отдельные линии, углы сшиваются Coincident-ограничениями.
    let a0 = s.add_point(0.0, 0.0);
    let a1 = s.add_point(10.4, 0.5);
    let b0 = s.add_point(10.3, 0.4);
    let b1 = s.add_point(9.7, 10.2);
    let c0 = s.add_point(9.6, 10.1);
    let c1 = s.add_point(-0.2, 9.7);
    let d0 = s.add_point(-0.1, 9.8);
    let d1 = s.add_point(0.2, -0.2);

    let bottom = s.add_line(a0, a1);
    let right = s.add_line(b0, b1);
    let top = s.add_line(c0, c1);
    let left = s.add_line(d0, d1);

    s.add_constraint(Constraint::Coincident { a: a1, b: b0 });
    s.add_constraint(Constraint::Coincident { a: b1, b: c0 });
    s.add_constraint(Constraint::Coincident { a: c1, b: d0 });
    s.add_constraint(Constraint::Coincident { a: d1, b: a0 });

    s.add_constraint(Constraint::Horizontal { line: bottom });
    s.add_constraint(Constraint::Vertical { line: right });
    s.add_constraint(Constraint::Horizontal { line: top });
    s.add_constraint(Constraint::Vertical { line: left });

    s.add_constraint(Constraint::Distance {
        a: a0,
        b: a1,
        d: 10.0,
    });
    s.add_constraint(Constraint::Distance {
        a: b0,
        b: b1,
        d: 10.0,
    });

    let report = s.solve().expect("квадрат совместен");
    assert!(report.residual <= 1e-9, "остаток {}", report.residual);

    // Все стороны по 10 мм, углы прямые (H/V уже гарантируют это).
    for line in [bottom, right, top, left] {
        let len = line_len(&s, line);
        assert!((len - 10.0).abs() <= TOL, "сторона {line} = {len}");
    }
    assert!(
        (line_len(&s, bottom) + line_len(&s, right) + line_len(&s, top) + line_len(&s, left)
            - 40.0)
            .abs()
            <= 4.0 * TOL
    );

    // Сшитые углы действительно совпали.
    for (p, q) in [(a1, b0), (b1, c0), (c1, d0), (d1, a0)] {
        let (p, q) = (s.point(p).unwrap(), s.point(q).unwrap());
        assert!((p.x - q.x).abs() <= TOL && (p.y - q.y).abs() <= TOL);
    }

    // Горизонтальность/вертикальность после решения.
    let (a, b) = (s.point(a0).unwrap(), s.point(a1).unwrap());
    assert!((a.y - b.y).abs() <= TOL, "низ не горизонтален");
    let (c, d) = (s.point(b0).unwrap(), s.point(b1).unwrap());
    assert!((c.x - d.x).abs() <= TOL, "правая сторона не вертикальна");

    // 16 параметров − 14 независимых уравнений = 2 (перенос квадрата).
    assert_eq!(report.dof, 2, "dof = {}", report.dof);
}

// --- 4. FixedPoint -------------------------------------------------------

#[test]
fn fixed_point_does_not_move() {
    let mut s = Sketch::new();
    let anchor = s.add_point(5.0, 5.0);
    let moving = s.add_point(0.0, 0.0);
    s.add_constraint(Constraint::FixedPoint { p: anchor });
    s.add_constraint(Constraint::Distance {
        a: anchor,
        b: moving,
        d: 10.0,
    });

    let report = s.solve().expect("система совместна");

    let (ax, ay) = xy(&s, anchor);
    assert!(
        (ax - 5.0).abs() <= 1e-9 && (ay - 5.0).abs() <= 1e-9,
        "закреплённая точка сдвинулась в ({ax}, {ay})"
    );
    let (mx, my) = xy(&s, moving);
    let d = (mx - 5.0).hypot(my - 5.0);
    assert!((d - 10.0).abs() <= TOL, "расстояние {d}");
    // 4 параметра − 3 уравнения = 1 (вращение вокруг закреплённой точки).
    assert_eq!(report.dof, 1, "dof = {}", report.dof);
}

#[test]
fn fixed_points_are_pinned_by_their_anchor() {
    // Обе точки закреплены, расстояние между ними уже 10: решать нечего.
    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    let b = s.add_point(6.0, 8.0);
    s.add_constraint(Constraint::FixedPoint { p: a });
    s.add_constraint(Constraint::FixedPoint { p: b });

    let report = s.solve().expect("система совместна");
    assert_eq!(report.iterations, 0, "решать было нечего");
    assert_eq!(xy(&s, a), (0.0, 0.0));
    assert_eq!(xy(&s, b), (6.0, 8.0));
    assert_eq!(report.dof, 0);
}

// --- 5. Противоречивая система -------------------------------------------

#[test]
fn conflicting_distances_return_err() {
    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    let b = s.add_point(5.0, 0.0);
    s.add_constraint(Constraint::Distance { a, b, d: 10.0 });
    s.add_constraint(Constraint::Distance { a, b, d: 20.0 });

    let err = s.solve().expect_err("противоречие должно вернуть ошибку");
    assert!(
        matches!(err, CadError::SketchUnsatisfied(_)),
        "неожиданная ошибка: {err}"
    );

    // Координаты не испорчены неудачным решением.
    assert_eq!(xy(&s, a), (0.0, 0.0));
    assert_eq!(xy(&s, b), (5.0, 0.0));
}

#[test]
fn violated_triangle_inequality_returns_err() {
    let mut s = Sketch::new();
    let p0 = s.add_point(0.0, 0.0);
    let p1 = s.add_point(1.0, 0.0);
    let p2 = s.add_point(0.5, 1.0);
    s.add_constraint(Constraint::Distance {
        a: p0,
        b: p1,
        d: 1.0,
    });
    s.add_constraint(Constraint::Distance {
        a: p1,
        b: p2,
        d: 1.0,
    });
    s.add_constraint(Constraint::Distance {
        a: p0,
        b: p2,
        d: 10.0,
    });

    let err = s.solve().expect_err("треугольник 1-1-10 невозможен");
    assert!(matches!(err, CadError::SketchUnsatisfied(_)));
}

// --- Прочее: валидация и краевые случаи ----------------------------------

#[test]
fn unknown_indices_return_err_not_panic() {
    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    s.add_constraint(Constraint::Distance { a, b: 42, d: 1.0 });
    let err = s.solve().expect_err("несуществующая точка");
    assert!(matches!(err, CadError::InvalidParameter(_)));

    let mut s = Sketch::new();
    s.add_constraint(Constraint::Horizontal { line: 7 });
    assert!(matches!(
        s.solve().expect_err("несуществующая линия"),
        CadError::InvalidParameter(_)
    ));

    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    let b = s.add_point(1.0, 0.0);
    s.add_constraint(Constraint::Distance { a, b, d: f64::NAN });
    assert!(matches!(
        s.solve().expect_err("NaN в размере"),
        CadError::InvalidParameter(_)
    ));
}

#[test]
fn empty_and_unconstrained_sketches() {
    let mut empty = Sketch::new();
    let report = empty.solve().expect("пустой скетч решается тривиально");
    assert_eq!(report.dof, 0);
    assert_eq!(report.iterations, 0);

    let mut free = Sketch::new();
    free.add_point(1.0, 2.0);
    free.add_point(3.0, 4.0);
    let report = free.solve().expect("без ограничений решать нечего");
    assert_eq!(report.dof, 4);
    assert_eq!(report.iterations, 0);
    assert_eq!(xy(&free, 0), (1.0, 2.0));
}

#[test]
fn coincident_points_merge() {
    let mut s = Sketch::new();
    let a = s.add_point(0.0, 0.0);
    let b = s.add_point(3.0, 4.0);
    s.add_constraint(Constraint::Coincident { a, b });

    let report = s.solve().expect("совмещение совместно");
    let (pa, pb) = (s.point(a).unwrap(), s.point(b).unwrap());
    assert!(pa.distance(pb) <= 1e-9, "точки не совпали");
    // 4 параметра − 2 уравнения = 2.
    assert_eq!(report.dof, 2);
    assert!(report.residual <= 1e-9);
}
