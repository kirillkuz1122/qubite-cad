//! Qubite CAD — точка входа CLI `qc`.
//!
//! Разбор аргументов и команды живут в [`cli`]: `demo`, `build`, `export`,
//! `info`, `validate`. Без подкоманды запускается демо.

mod cli;
mod commands;

fn main() -> std::process::ExitCode {
    cli::run_from_env()
}
