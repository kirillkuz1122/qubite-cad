//! Тесты чистой раскладки плиты (`qubite_cad::pack::pack_plate`) — без GUI.

use qubite_cad::pack::{PackItem, Placement, pack_plate};

fn cube(name: &str, side: f64) -> PackItem {
    PackItem::new(name, side, side, side)
}

/// Габарит детали с учётом поворота: `(ширина по X, глубина по Y)`, мм.
fn placed_size(item: &PackItem, placement: Placement) -> (f64, f64) {
    if placement.rotated {
        (item.depth, item.width)
    } else {
        (item.width, item.depth)
    }
}

/// Проверяет, что все детали внутри стола и не пересекаются с зазором `gap`.
fn assert_valid_layout(items: &[PackItem], placements: &[Placement], bed: (f64, f64), gap: f64) {
    assert_eq!(items.len(), placements.len());
    let (bed_x, bed_y) = bed;
    for (item, placement) in items.iter().zip(placements) {
        let (width, depth) = placed_size(item, *placement);
        assert!(
            placement.x >= 0.0 && placement.y >= 0.0,
            "{}: отрицательная координата {placement:?}",
            item.name
        );
        assert!(
            placement.x + width <= bed_x + 1e-6,
            "{}: выход за стол по X: {} + {} > {bed_x}",
            item.name,
            placement.x,
            width
        );
        assert!(
            placement.y + depth <= bed_y + 1e-6,
            "{}: выход за стол по Y: {} + {} > {bed_y}",
            item.name,
            placement.y,
            depth
        );
    }
    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            let (aw, ad) = placed_size(&items[i], placements[i]);
            let (bw, bd) = placed_size(&items[j], placements[j]);
            let (ax, ay) = (placements[i].x, placements[i].y);
            let (bx, by) = (placements[j].x, placements[j].y);
            let separated = ax + aw + gap <= bx + 1e-6
                || bx + bw + gap <= ax + 1e-6
                || ay + ad + gap <= by + 1e-6
                || by + bd + gap <= ay + 1e-6;
            assert!(
                separated,
                "детали «{}» и «{}» пересекаются или ближе зазора {gap} мм",
                items[i].name, items[j].name
            );
        }
    }
}

#[test]
fn empty_plate_is_ok() {
    let placements = pack_plate(&[], (250.0, 210.0), 3.0).expect("пустая плита");
    assert!(placements.is_empty());
}

#[test]
fn three_cubes_fit_without_overlap() {
    let items = vec![cube("a", 20.0), cube("b", 20.0), cube("c", 20.0)];
    let placements = pack_plate(&items, (250.0, 210.0), 2.0).expect("3 куба должны влезть");
    assert_eq!(placements.len(), 3);
    assert_valid_layout(&items, &placements, (250.0, 210.0), 2.0);
}

#[test]
fn twenty_plates_do_not_fit() {
    let items: Vec<PackItem> = (0..20)
        .map(|index| cube(&format!("plate{index}"), 100.0))
        .collect();
    let err = pack_plate(&items, (250.0, 210.0), 3.0).expect_err("20 плит 100×100 не влезают");
    assert!(err.contains("не помещаются"), "{err}");
    assert!(err.contains("«plate12»"), "{err}");
    assert!(err.contains("100.0×100.0"), "{err}");
}

#[test]
fn item_bigger_than_bed_returns_error_with_name() {
    let items = vec![PackItem::new("huge_plate", 300.0, 200.0, 10.0)];
    let err = pack_plate(&items, (250.0, 210.0), 3.0).expect_err("деталь больше стола");
    assert!(err.contains("«huge_plate»"), "{err}");
    assert!(err.contains("300.0×200.0"), "{err}");
}

#[test]
fn rotation_and_new_rows_stay_valid() {
    // Входной порядок [c, b, a]: сортировка по площади даст a, b, c, но
    // результат обязан сохранить индексы входа.
    let items = vec![
        PackItem::new("c", 20.0, 10.0, 5.0),
        PackItem::new("b", 30.0, 30.0, 10.0),
        PackItem::new("a", 40.0, 120.0, 10.0),
    ];
    let placements = pack_plate(&items, (130.0, 100.0), 3.0).expect("раскладка");
    assert_valid_layout(&items, &placements, (130.0, 100.0), 3.0);
    // «a» (40×120) не влезает без поворота в 130×100 → повёрнута (120×40).
    let pa = placements[2];
    assert!(pa.rotated, "ожидался поворот «a»: {pa:?}");
    assert_eq!((pa.x, pa.y), (0.0, 0.0));
    // «b» уходит на следующий ряд.
    assert!(placements[1].y > pa.y, "b={:?} a={:?}", placements[1], pa);
}

#[test]
fn bad_bed_or_gap_is_error() {
    let items = vec![cube("a", 20.0)];
    assert!(pack_plate(&items, (0.0, 210.0), 3.0).is_err());
    assert!(pack_plate(&items, (250.0, 210.0), -1.0).is_err());
    assert!(pack_plate(&items, (250.0, 210.0), f64::NAN).is_err());
    let bad_item = vec![PackItem::new("bad", 20.0, 0.0, 5.0)];
    assert!(pack_plate(&bad_item, (250.0, 210.0), 3.0).is_err());
}
