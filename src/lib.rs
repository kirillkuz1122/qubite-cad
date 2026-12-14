//! Qubite CAD — параметрический CAD для Linux.
//!
//! Ядро на `cadrum` (статически слинкованный headless OpenCASCADE 8.0.2).
//! Модульная структура:
//! - [`kernel`] — примитивы и трансформации;
//! - [`boolean`] — булевы операции;
//! - [`fillet`] — скругления и фаски;
//! - [`io`] — экспорт STEP/STL;
//! - [`part`] — параметрическая модель детали;
//! - [`sketch`] — 2D-скетчер с ограничениями;
//! - [`error`] — единый тип ошибок.

pub mod boolean;
pub mod error;
pub mod fillet;
pub mod io;
pub mod kernel;
pub mod part;
pub mod sketch;

/// Реэкспорт геометрического ядра: [`cadrum::Solid`] — тип тела, с которым
/// работают все публичные функции крейта.
pub use cadrum::{self, Solid};
