//! `qc-gui` — окно Qubite CAD (feature `gui`).
//!
//! Тонкая обёртка: clap разбирает путь к part.json, всё остальное — в
//! [`qubite_cad::gui`].

use std::path::PathBuf;

use clap::Parser;

/// Окно Qubite CAD: загрузка part.json, 3D-вьюпорт, экспорт STEP/STL.
#[derive(Debug, Parser)]
#[command(name = "qc-gui", version, about)]
struct Args {
    /// Путь к part.json; без него деталь можно загрузить из окна.
    #[arg(value_name = "PART.json")]
    part: Option<PathBuf>,
}

fn main() -> eframe::Result<()> {
    let args = Args::parse();
    qubite_cad::gui::run(args.part)
}
