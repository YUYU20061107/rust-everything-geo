//! Byte-level receipts for trusted, quiescent local datasets.
//! Inputs are relative to the invocation directory; outputs to the manifest.
use crate::Res;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Default)]
pub struct Inputs(BTreeMap<PathBuf, String>);
fn safe(p: &Path) -> Res<&str> {
    let s = p.to_str().ok_or("Expected UTF-8 file path")?;
    if s.is_empty() || s.chars().any(char::is_control) || s.contains("://") {
        return Err("Use a local path without control characters".into());
    }
    Ok(s)
}
pub fn check_sidecars(p: &Path, known: impl Fn(&Path) -> bool) -> Res<()> {
    for ext in [".aux.xml", ".msk", ".ovr"] {
        let mut sibling = p.as_os_str().to_owned();
        sibling.push(ext);
        let sidecar = Path::new(&sibling);
        match fs::symlink_metadata(sidecar) {
            Ok(_) if !known(sidecar) => {
                return Err(format!("Untracked GDAL sidecar: {}", sidecar.display()))
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(())
}
pub fn digest(p: &Path) -> Res<String> {
    safe(p)?;
    if !p.is_file() {
        return Err(format!("Expected regular local file: {}", p.display()));
    }
    let file = fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let result = Command::new("sha256sum")
        .stdin(file)
        .output()
        .map_err(|e| format!("sha256sum (coreutils) required: {e}"))?;
    let hex = std::str::from_utf8(&result.stdout)
        .ok()
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("");
    if !result.status.success() || hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("Cannot hash {}", p.display()));
    }
    Ok(hex.into())
}
impl Inputs {
    pub fn add(&mut self, p: &Path) -> Res<()> {
        if !self.0.contains_key(p) {
            self.0.insert(p.to_owned(), digest(p)?);
        }
        Ok(())
    }
    pub fn seal(&self, outputs: &[&Path]) -> Res<String> {
        let mut text = String::new();
        for p in self.0.keys() {
            check_sidecars(p, |sidecar| self.0.contains_key(sidecar))?;
        }
        for (p, old) in &self.0 {
            if &digest(p)? != old {
                return Err(format!("Input changed during processing: {}", p.display()));
            }
            text.push_str(&format!("I\t{old}\t{}\n", safe(p)?));
        }
        for p in outputs {
            check_sidecars(p, |_| false)?;
            let name = p.file_name().ok_or("Missing output filename")?;
            text.push_str(&format!("O\t{}\t{}\n", digest(p)?, safe(Path::new(name))?));
        }
        Ok(text)
    }
}
pub fn verify(manifest: &Path) -> Res<()> {
    let r = Command::new("jq")
        .args(["-er", "-s", include_str!("verify.jq")])
        .stdin(fs::File::open(manifest).map_err(|e| e.to_string())?)
        .output()
        .map_err(|e| format!("Cannot read manifest: {e}"))?;
    if !r.status.success() {
        return Err(format!(
            "Invalid receipt: {}",
            String::from_utf8_lossy(&r.stderr)
        ));
    }
    let text = String::from_utf8(r.stdout).map_err(|e| e.to_string())?;
    let mut inputs = std::collections::BTreeSet::new();
    let mut outputs = std::collections::BTreeSet::new();
    let mut count = 0;
    for line in text.lines() {
        let cols: Vec<_> = line.split('\t').collect();
        if cols.len() != 3 {
            return Err("Malformed receipt".into());
        }
        let p = if cols[0] == "I" {
            PathBuf::from(cols[2])
        } else {
            let name = Path::new(cols[2]);
            if name.file_name() != Some(name.as_os_str()) {
                return Err("Expected local output filename".into());
            }
            manifest.parent().unwrap_or(Path::new(".")).join(name)
        };
        let unique = if cols[0] == "I" {
            inputs.insert(p.clone())
        } else {
            outputs.insert(p.clone())
        };
        if !unique {
            return Err("Duplicate digest receipt".into());
        }
        if digest(&p)? != cols[1] {
            return Err(format!("SHA-256 mismatch: {}", p.display()));
        }
        count += 1;
    }
    for p in inputs.iter() {
        check_sidecars(p, |s| inputs.contains(s))?;
    }
    for p in outputs.iter() {
        check_sidecars(p, |_| false)?;
    }
    println!("OK: {count} file SHA-256 digests match this receipt");
    Ok(())
}
