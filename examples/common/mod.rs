//! Input handling shared by the CLI examples (`#[path]`-included, not an example itself).

use std::io::Read;

/// Reads each file named in `paths`, or all of stdin when `paths` is empty or `-`.
///
/// Returns `(display name, contents)` pairs.
pub fn read_inputs(paths: &[String]) -> Result<Vec<(String, String)>, String> {
    if paths.is_empty() {
        return read_inputs(&["-".to_string()]);
    }
    paths
        .iter()
        .map(|p| {
            if p == "-" {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("reading stdin: {e}"))?;
                return Ok(("<stdin>".to_string(), buf));
            }
            std::fs::read_to_string(p)
                .map(|text| (p.clone(), text))
                .map_err(|e| format!("{p}: {e}"))
        })
        .collect()
}
