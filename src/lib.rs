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
//! - [`gcode`] — потоковый разбор G-code (слои, время, пластик);
//! - [`slicer`] — обнаружение OrcaSlicer и нарезка через его CLI;
//! - [`error`] — единый тип ошибок;
//! - [`viewport`] — offscreen-рендер (feature `viewport`, wgpu/glam/PNG).

pub mod atomic;
pub mod boolean;
pub mod cache;
pub mod check;
pub mod command_catalog;
pub mod document;
pub mod drawing;
pub mod error;
pub mod exact_sketch;
pub mod expr;
pub mod fillet;
pub mod font5x7;
pub mod gcode;
#[cfg(feature = "gui")]
pub mod gui;
pub mod history;
pub mod io;
pub mod kernel;
pub mod materials;
pub mod pack;
pub mod part;
pub mod preflight;
pub mod shell;
pub mod sketch;
pub mod slicer;
pub mod template;
pub mod threemf;
pub mod topology;
#[cfg(feature = "viewport")]
pub mod viewport;

pub use cache::{CacheStats, EvalCache};
/// Реэкспорт геометрического ядра: [`cadrum::Solid`] — тип тела, с которым
/// работают все публичные функции крейта.
pub use cadrum::{self, Solid};
