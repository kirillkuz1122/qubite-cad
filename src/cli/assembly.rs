use std::{path::PathBuf, process::ExitCode};

use qubite_cad::{
    document::{AssemblyEdit, AssemblySession, Document, DocumentError},
    error::CadError,
};
use serde_json::json;

#[derive(Debug, clap::Args)]
pub struct AssemblyArgs {
    /// Source .qcad.json containing an assembly root and reusable definitions.
    input: PathBuf,
    /// JSON array of placement edits; see docs/DOCUMENT.md.
    #[arg(long, requires = "out")]
    edits: Option<String>,
    /// Write to a new file, never replacing an existing path.
    #[arg(long, requires = "edits")]
    out: Option<PathBuf>,
}

fn error(e: DocumentError) -> CadError {
    match e {
        DocumentError::Io { path, source } => CadError::Io { path, source },
        other => CadError::InvalidParameter(other.to_string()),
    }
}

pub(super) fn run(
    args: &AssemblyArgs,
    quiet: bool,
    json_output: bool,
) -> Result<ExitCode, CadError> {
    let source = Document::from_file(&args.input).map_err(error)?;
    let mut session = AssemblySession::new(source).map_err(error)?;
    let results = match &args.edits {
        Some(text) => {
            let edits: Vec<AssemblyEdit> = serde_json::from_str(text)?;
            session
                .apply_batch(edits)
                .map_err(|e| CadError::InvalidParameter(e.to_string()))?
        }
        None => Vec::new(),
    };
    let document = session.document();
    let inspection = document.inspect_assembly().map_err(error)?;
    if let Some(path) = &args.out {
        document.save_new(path).map_err(error)?;
    }
    if json_output {
        println!(
            "{}",
            json!({ "assembly": inspection, "edits": results, "output": args.out })
        );
    } else if !quiet {
        println!(
            "{}: {} definitions, {} leaf placements",
            document.name(),
            inspection.definitions.len(),
            inspection.occurrences.len()
        );
        for placement in inspection.occurrences {
            println!(
                "{:?}: component {} at {:?} mm",
                placement.path.iter().map(|id| id.0).collect::<Vec<_>>(),
                placement.component.0,
                placement.world_pose.translation_mm
            );
        }
        if let Some(path) = &args.out {
            println!("Saved {}", path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}
