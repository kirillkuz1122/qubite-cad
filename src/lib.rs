//! Qubite CAD — параметрический CAD для Linux.
//!
//! Ядро на `cadrum` (статически слинкованный headless OpenCASCADE 8.0.2).
//! Модульная структура:
//! - [`kernel`] — примитивы и трансформации;
//! - [`boolean`] — булевы операции;
//! - [`fillet`] — скругления и фаски;
//! - [`io`] — экспорт STEP/STL/3MF и тесселяция;
//! - [`check`] — проверка сетки перед печатью (манифолд, размеры);
//! - [`threemf`] — экспорт 3MF (минимальный OPC/ZIP);
//! - [`part`] — параметрическая модель детали;
//! - [`sketch`] — 2D-скетчер с ограничениями;
//! - [`error`] — единый тип ошибок;
//! - [`viewport`] — offscreen-рендер (feature `viewport`, wgpu/glam/PNG).

pub mod boolean;
pub mod check;
pub mod error;
pub mod fillet;
#[cfg(feature = "gui")]
pub mod gui;
pub mod history;
pub mod io;
pub mod kernel;
pub mod part;
pub mod shell;
pub mod sketch;
pub mod template;
pub mod threemf;
#[cfg(feature = "viewport")]
pub mod viewport;

/// Реэкспорт геометрического ядра: [`cadrum::Solid`] — тип тела, с которым
/// работают все публичные функции крейта.
pub use cadrum::{self, Solid};
