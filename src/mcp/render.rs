//! Снимки детали: камера по виду, offscreen-рендер в PNG и base64.

use std::fs;
use std::path::Path;

use qubite_cad::Solid;
use qubite_cad::error::CadError;
use qubite_cad::viewport::{Camera, MeshData, OffscreenRenderer};
use serde_json::Value;

use super::model::{E_ARG, E_IO, E_LIMIT, E_RENDER, ToolError, cad_error_tool};

/// Максимальная сторона PNG, пикселей.
pub const MAX_RENDER_SIDE: u32 = 1600;
/// Максимум пикселей в кадре.
pub const MAX_RENDER_PIXELS: u32 = 2_000_000;
/// Допуск тесселяции для превью, мм.
const RENDER_TOLERANCE: f64 = 0.1;

/// Направление камеры и вектор «вверх» для вида.
pub struct View {
    /// Единичное направление от `target` к `eye`.
    pub direction: [f32; 3],
    /// Вектор «вверх».
    pub up: [f32; 3],
}

/// Разбирает `view`: `"iso"|"front"|"top"|"right"` или `{azimuth_deg,elevation_deg}`.
///
/// `None` — изометрия по умолчанию.
pub fn parse_view(value: Option<&Value>) -> Result<View, ToolError> {
    let Some(value) = value else {
        return Ok(iso());
    };
    if let Some(name) = value.as_str() {
        return match name {
            "iso" => Ok(iso()),
            "front" => Ok(View {
                direction: [0.0, -1.0, 0.0],
                up: [0.0, 0.0, 1.0],
            }),
            "top" => Ok(View {
                direction: [0.0, 0.0, 1.0],
                up: [0.0, 1.0, 0.0],
            }),
            "right" => Ok(View {
                direction: [1.0, 0.0, 0.0],
                up: [0.0, 0.0, 1.0],
            }),
            other => Err(ToolError::new(
                E_ARG,
                format!("view: неизвестный вид «{other}»; допустимы iso, front, top, right"),
            )
            .with_path("/view")
            .with_retryable(false)),
        };
    }
    let Some(obj) = value.as_object() else {
        return Err(ToolError::new(
            E_ARG,
            "view: ожидается строка (iso|front|top|right) или объект {azimuth_deg,elevation_deg}",
        )
        .with_path("/view")
        .with_retryable(false));
    };
    let azimuth = obj
        .get("azimuth_deg")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            ToolError::new(
                E_ARG,
                "view.azimuth_deg: ожидается конечное число (градусы)",
            )
            .with_path("/view/azimuth_deg")
        })?;
    let elevation = obj
        .get("elevation_deg")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            ToolError::new(
                E_ARG,
                "view.elevation_deg: ожидается конечное число (градусы)",
            )
            .with_path("/view/elevation_deg")
        })?;
    let az = (azimuth as f32).to_radians();
    let el = (elevation.clamp(-89.99, 89.99) as f32).to_radians();
    let direction = [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()];
    Ok(View {
        direction,
        up: [0.0, 0.0, 1.0],
    })
}

fn iso() -> View {
    // Тот же изометрический ракурс, что у `Camera::new` (азимут 45°, подъём 30°).
    View {
        direction: [0.612_372_4, 0.612_372_4, 0.5],
        up: [0.0, 0.0, 1.0],
    }
}

/// Проверяет лимиты размера кадра.
pub fn check_size(width: u32, height: u32) -> Result<(), ToolError> {
    if width == 0 || height == 0 {
        return Err(ToolError::new(
            E_ARG,
            format!("width и height должны быть > 0, получено {width}×{height}"),
        )
        .with_path("/width"));
    }
    if width > MAX_RENDER_SIDE || height > MAX_RENDER_SIDE {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "размер кадра {width}×{height} больше предела {MAX_RENDER_SIDE}×{MAX_RENDER_SIDE}"
            ),
        )
        .with_path("/width"));
    }
    if width.saturating_mul(height) > MAX_RENDER_PIXELS {
        return Err(ToolError::new(
            E_LIMIT,
            format!("кадр {width}×{height} больше предела {MAX_RENDER_PIXELS} пикселей"),
        )
        .with_path("/width"));
    }
    Ok(())
}

/// Камера, вписывающая тело в кадр с выбранного направления.
pub fn camera_for(solid: &Solid, view: &View) -> Camera {
    let mut camera = Camera::new();
    camera.up = view.up;
    camera.target = [0.0; 3];
    camera.eye = [
        view.direction[0] * 10.0,
        view.direction[1] * 10.0,
        view.direction[2] * 10.0,
    ];
    let [min, max] = solid.bounding_box();
    camera.fit((
        [min.x as f32, min.y as f32, min.z as f32],
        [max.x as f32, max.y as f32, max.z as f32],
    ));
    camera
}

/// Рисует тело в PNG по пути `path` и возвращает камеру и байты файла.
pub fn render_png(
    solid: &Solid,
    view: &View,
    width: u32,
    height: u32,
    path: &Path,
) -> Result<(Camera, Vec<u8>), ToolError> {
    check_size(width, height)?;
    let mesh = MeshData::from_solid(solid, RENDER_TOLERANCE).map_err(|err| match err {
        CadError::InvalidParameter(message) => {
            ToolError::new(E_RENDER, format!("тесселяция тела: {message}")).with_retryable(false)
        }
        other => cad_error_tool(&other),
    })?;
    let mut renderer = OffscreenRenderer::new(width, height).map_err(map_renderer_error)?;
    let camera = camera_for(solid, view);
    renderer
        .save_png(&mesh, &camera, path)
        .map_err(|err| match err {
            CadError::Io { source, .. } => ToolError::new(
                E_IO,
                format!("не удалось записать PNG {}: {source}", path.display()),
            )
            .with_retryable(false),
            other => cad_error_tool(&other),
        })?;
    let bytes = fs::read(path).map_err(|source| {
        ToolError::new(
            E_IO,
            format!("не удалось прочитать PNG {}: {source}", path.display()),
        )
        .with_retryable(false)
    })?;
    Ok((camera, bytes))
}

fn map_renderer_error(err: CadError) -> ToolError {
    match &err {
        CadError::Viewport(message) if message.contains("no adapter") => {
            ToolError::new(E_RENDER, "нет wgpu-адаптера: offscreen-рендер недоступен")
                .with_hint(
                    "на headless-сервере установите Vulkan/GL (mesa-vulkan-drivers, lavapipe)",
                )
                .with_retryable(true)
        }
        CadError::InvalidParameter(message) => ToolError::new(
            E_LIMIT,
            format!("размер кадра не поддерживается: {message}"),
        )
        .with_path("/width")
        .with_retryable(false),
        other => cad_error_tool(other),
    }
}

/// Base64 (стандартный алфавит, с паддингом), без внешних зависимостей.
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64_encode;

    #[test]
    fn base64_matches_reference_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0x89, 0x50, 0x4e, 0x47]), "iVBORw==");
    }
}
