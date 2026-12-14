// Support Linux machines with the GDAL runtime but without the unversioned
// libgdal.so symlink normally supplied by libgdal-dev.
fn main() {
    println!("cargo:rerun-if-env-changed=GDAL_LIB_DIR");
    if let Some(dir) = std::env::var_os("GDAL_LIB_DIR") {
        println!(
            "cargo:rustc-link-search=native={}",
            std::path::PathBuf::from(dir).display()
        );
    } else {
        #[cfg(target_os = "linux")]
        {
            if let Ok(list) = std::process::Command::new("ldconfig").arg("-p").output() {
                let found = String::from_utf8_lossy(&list.stdout);
                if let Some(p) = found
                    .lines()
                    .find(|l| l.trim().starts_with("libgdal.so."))
                    .and_then(|l| l.split_whitespace().last())
                {
                    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
                    let link = out.join("libgdal.so");
                    if link.is_symlink() {
                        std::fs::remove_file(&link).unwrap();
                    }
                    std::os::unix::fs::symlink(p, link).unwrap();
                    println!("cargo:rustc-link-search=native={}", out.display());
                }
            }
        }
    }
    println!("cargo:rustc-link-lib=dylib=gdal");
}
