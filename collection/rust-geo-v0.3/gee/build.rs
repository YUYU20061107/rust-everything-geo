use std::{path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-env-changed=GDAL_LIBRARY");
    #[cfg(target_os = "linux")]
    {
        let path = std::env::var("GDAL_LIBRARY").ok().or_else(|| {
            let output = Command::new("ldconfig").arg("-p").output().ok()?;
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .find(|l| l.trim_start().starts_with("libgdal.so"))
                .and_then(|l| l.split_whitespace().last())
                .map(String::from)
        });
        if let Some(p) = path {
            let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
            let alias = out.join("libgdal.so");
            let _ = std::fs::remove_file(&alias);
            std::os::unix::fs::symlink(std::fs::canonicalize(p).expect("GDAL_LIBRARY"), alias)
                .unwrap();
            println!("cargo:rustc-link-search=native={}", out.display());
        }
    }
    println!("cargo:rustc-link-lib=dylib=gdal");
}
