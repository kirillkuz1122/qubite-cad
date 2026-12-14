//! Qubite CAD — smoke test: build a parametric cube and export to STEP.
//! Vertical slice RB: geometry kernel (truck) → STEP output works on Linux.

use std::io::Write as _;

use truck_modeling::*;
use truck_stepio::out;
use truck_topology::compress::CompressedSolid;

fn main() {
    let t = std::time::Instant::now();
    // Parametric "feature": box centered at origin, driven by three dims.
    let dims = [2.0f64, 1.5, 0.8];
    let v = builder::vertex(Point3::new(-dims[0] / 2.0, -dims[1] / 2.0, -dims[2] / 2.0));
    let e = builder::tsweep(&v, Vector3::new(dims[0], 0.0, 0.0));
    let f = builder::tsweep(&e, Vector3::new(0.0, dims[1], 0.0));
    let cube: Solid = builder::tsweep(&f, Vector3::new(0.0, 0.0, dims[2]));

    // Compress to a JSON-serializable STEP model and render a STEP document.
    let compressed: CompressedSolid<Point3, Curve, Surface> = cube.compress();
    let step_str = out::CompleteStepDisplay::new(
        out::StepModel::from(&compressed),
        out::StepHeaderDescriptor {
            organization_system: "Qubite-CAD".to_owned(),
            ..Default::default()
        },
    )
    .to_string();

    std::fs::create_dir_all("examples_output").ok();
    let mut f = std::fs::File::create("examples_output/box.stp").expect("create step file");
    f.write_all(step_str.as_bytes()).expect("write step");
    drop(f);

    let meta = std::fs::metadata("examples_output/box.stp").unwrap();
    println!(
        "OK: box {}x{}x{} built in {:?}, STEP file {} bytes",
        dims[0],
        dims[1],
        dims[2],
        t.elapsed(),
        meta.len()
    );

    // Re-parse the STEP to prove it round-trips.
    let parsed =
        ruststep::parser::parse(&std::fs::read_to_string("examples_output/box.stp").unwrap())
            .map_err(|e| format!("parse failed: {e:?}"));
    match parsed {
        Ok(_) => println!("STEP re-parse: Ok"),
        Err(e) => {
            println!("STEP re-parse: {e}");
            std::process::exit(2);
        }
    }
}
