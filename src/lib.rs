//! Qubite CAD — параметрический CAD для Linux.
//!
//! Ядро на чистм Rust B-rep (`truck`). Модульная структура:
//! - [`kernel`] — примитивы и трансформации;
//! - [`boolean`] — булевы операции;
//! - [`io`] — экспорт STEP/STL;
//! - [`part`] — параметрическая модель детали;
//! - [`sketch`] — 2D-скетчер с ограничениями;
//! - [`error`] — единый тип ошибок.

pub mod boolean;
pub mod error;
pub mod io;
pub mod kernel;
pub mod part;
pub mod sketch;
