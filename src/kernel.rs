//! Примитивы ядра Qubite CAD: параллелепипед, цилиндр, сфера, конус.
//!
//! Все функции строят точный B-rep (`truck` 0.6) сразу в целевых координатах:
//! смещение задаётся положением профиля на этапе построения, а не
//! последующей трансформацией готового тела — для примитивов так проще и
//! надёжнее (не нужно копировать топологию и следить за ориентацией граней).
//!
//! Соглашения по позиционированию (`at`):
//! - [`make_box`] — центр габаритной области;
//! - [`make_cylinder`] и [`make_cone`] — центр основания, ось `Z`,
//!   тело растёт в сторону `+Z`;
//! - [`make_sphere`] — центр сферы.
//!
//! Параметр `segments` валидируется (`>= 3`) и зарезервирован под
//! тесселяцию: в `truck` 0.6 круг и сфера строятся точными поверхностями
//! вращения, поэтому на B-rep он не влияет. Число сегментов понадобится на
//! этапе экспорта в сетку (STL/визуализация).

use std::f64::consts::TAU;

use truck_modeling::{Point3, Rad, Shell, Solid, Vector3, Wire, builder};

use crate::error::CadError;

/// Проверяет, что значение — положительное конечное число.
fn positive(name: &str, value: f64) -> Result<f64, CadError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: ожидается положительное конечное число, получено {value}"
        )));
    }
    Ok(value)
}

/// Проверяет, что число сегментов достаточно для замкнутого профиля.
fn check_segments(segments: u32) -> Result<usize, CadError> {
    if segments < 3 {
        return Err(CadError::InvalidParameter(format!(
            "segments: ожидается не меньше 3, получено {segments}"
        )));
    }
    Ok(segments as usize)
}

/// Проверяет координаты точки позиционирования и переводит их в [`Point3`].
fn point(at: [f64; 3]) -> Result<Point3, CadError> {
    for (axis, value) in ["x", "y", "z"].iter().zip(at.iter()) {
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "at.{axis}: координата должна быть конечным числом, получено {value}"
            )));
        }
    }
    Ok(Point3::new(at[0], at[1], at[2]))
}

/// Заворачивает построенную оболочку в корректное замкнутое тело.
fn solid_from_shell(shell: Shell, shape: &str) -> Result<Solid, CadError> {
    Solid::try_new(vec![shell]).map_err(|err| {
        CadError::InvalidParameter(format!("{shape}: не удалось построить тело ({err})"))
    })
}

/// Параллелепипед с размерами `size` (`X`, `Y`, `Z`) и центром в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если какой-то размер не положителен или
/// координата `at` не является конечным числом.
pub fn make_box(size: [f64; 3], at: [f64; 3]) -> Result<Solid, CadError> {
    let [sx, sy, sz] = [
        positive("size.x", size[0])?,
        positive("size.y", size[1])?,
        positive("size.z", size[2])?,
    ];
    let center = point(at)?;

    // Стартовая вершина — дальний угол по каждой оси; три протяжки вдоль X, Y, Z
    // дают замкнутое тело.
    let v = builder::vertex(Point3::new(
        center.x - sx / 2.0,
        center.y - sy / 2.0,
        center.z - sz / 2.0,
    ));
    let e = builder::tsweep(&v, Vector3::new(sx, 0.0, 0.0));
    let f = builder::tsweep(&e, Vector3::new(0.0, sy, 0.0));
    let solid: Solid = builder::tsweep(&f, Vector3::new(0.0, 0.0, sz));
    Ok(solid)
}

/// Цилиндр радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius`/`height` не положительны,
/// `segments < 3` или координата `at` не конечна.
pub fn make_cylinder(
    radius: f64,
    height: f64,
    segments: u32,
    at: [f64; 3],
) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let height = positive("height", height)?;
    check_segments(segments)?;
    let base = point(at)?;

    // Профиль: точка на окружности основания в плоскости XY. Полный оборот
    // вокруг оси Z даёт точный круг, натянутая на него плоскость — диск.
    let v = builder::vertex(Point3::new(base.x, base.y - radius, base.z));
    let circle = builder::rsweep(&v, base, Vector3::unit_z(), Rad(TAU));
    let disk = builder::try_attach_plane(&[circle]).map_err(|err| {
        CadError::InvalidParameter(format!("cylinder: не удалось построить основание ({err})"))
    })?;

    // Протяжка диска вдоль +Z на высоту.
    let solid: Solid = builder::tsweep(&disk, Vector3::new(0.0, 0.0, height));
    Ok(solid)
}

/// Сфера радиуса `radius` с центром в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius` не положителен,
/// `segments < 3` или координата `at` не конечна.
pub fn make_sphere(radius: f64, segments: u32, at: [f64; 3]) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    check_segments(segments)?;
    let center = point(at)?;

    // Профиль — полуокружность в плоскости XZ от северного полюса через
    // экватор к южному. Вращение профиля вокруг оси Z даёт сферу.
    let north = builder::vertex(Point3::new(center.x, center.y, center.z + radius));
    let south = builder::vertex(Point3::new(center.x, center.y, center.z - radius));
    let equator = Point3::new(center.x + radius, center.y, center.z);
    let arc = builder::circle_arc(&north, &south, equator);
    let wire: Wire = vec![arc].into();

    // `builder::cone` — вращение профиля: полюса лежат на оси, поэтому
    // вырожденные рёбра на полюсах схлопываются автоматически.
    let shell = builder::cone(&wire, Vector3::unit_z(), Rad(TAU));
    solid_from_shell(shell, "sphere")
}

/// Конус радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`,
/// вершина в `at + (0, 0, height)`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius`/`height` не положительны,
/// `segments < 3` или координата `at` не конечна.
pub fn make_cone(radius: f64, height: f64, segments: u32, at: [f64; 3]) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let height = positive("height", height)?;
    check_segments(segments)?;
    let base = point(at)?;

    // Профиль вращения: вершина -> точка на окружности основания -> центр
    // основания. Полный оборот вокруг оси Z замыкает боковую поверхность и
    // дно.
    let apex = builder::vertex(Point3::new(base.x, base.y, base.z + height));
    let rim = builder::vertex(Point3::new(base.x, base.y - radius, base.z));
    let center = builder::vertex(Point3::new(base.x, base.y, base.z));
    let wire: Wire = vec![builder::line(&apex, &rim), builder::line(&rim, &center)].into();

    let shell = builder::cone(&wire, Vector3::unit_z(), Rad(TAU));
    solid_from_shell(shell, "cone")
}
