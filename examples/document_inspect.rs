//! Exercise the new assembly core before the GUI gains a document editor.
use std::path::PathBuf;

use qubite_cad::document::Document;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| "examples/documents/wall-shelf.qcad.json".into());
    let doc = Document::from_file(&path)?;
    println!("{}: {} definitions", doc.name(), doc.components().len());
    for body in doc.build_bodies()? {
        println!(
            "{:?} → definition {}: {:.2} mm³ at {:?}",
            body.occurrence.path,
            body.occurrence.component.0,
            body.solid.volume(),
            body.occurrence.world_pose.translation_mm
        );
    }
    Ok(())
}
