//! Единый тип ошибок Qubite CAD.

use std::path::PathBuf;

/// Ошибки геометрических операций, ввода-вывода и разбора модели.
#[derive(Debug, thiserror::Error)]
pub enum CadError {
    /// Булева операция не смогла построить результат (вырожденная геометрия,
    /// касательные грани, пустое пересечение).
    #[error("boolean operation failed: the result is empty or degenerate")]
    BooleanFailed,

    /// Некорректный параметр фичи.
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),

    /// Ошибка файлового ввода-вывода.
    #[error("i/o error at {path}: {source}")]
    Io {
        /// Путь, на котором произошла ошибка.
        path: PathBuf,
        /// Исходная ошибка.
        source: std::io::Error,
    },

    /// Ошибка разбора JSON-описания детали.
    #[error("invalid part JSON: {0}")]
    Json(#[from] serde_json::Error),

    /// STEP-документ не прошёл обратный разбор.
    #[error("STEP validation failed: {0}")]
    StepValidation(String),

    /// Ошибка импорта STEP: файл не найден, не читается или не разобран.
    #[error("STEP import failed: {0}")]
    StepImport(String),

    /// Система ограничений эскиза несовместна: решатель не смог обнулить
    /// остатки за отведённые итерации.
    #[error("sketch constraints cannot be satisfied: {0}")]
    SketchUnsatisfied(String),

    /// Ошибка модуля вьюпорта (feature `viewport`): тесселяция тела,
    /// создание wgpu-устройства, рендер кадра или запись PNG.
    #[error("viewport error: {0}")]
    Viewport(String),
}
