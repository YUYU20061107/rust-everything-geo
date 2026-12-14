// Linux images may include GDAL's runtime library without the development symlink.
fn main() {
    println!("cargo:rerun-if-env-changed=GDAL_LIB_DIR");
    if let Ok(dir) = std::env::var("GDAL_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
    } else {
        #[cfg(target_os = "linux")]
        if let Ok(output) = std::process::Command::new("ldconfig").arg("-p").output() {
            let libs = String::from_utf8_lossy(&output.stdout);
            if let Some(path) = libs
                .lines()
                .filter_map(|l| l.split_whitespace().last())
                .find(|p| p.contains("/libgdal.so.") && std::path::Path::new(p).exists())
            {
                let out = std::env::var("OUT_DIR").unwrap();
                let link = std::path::Path::new(&out).join("libgdal.so");
                let _ = std::fs::remove_file(&link);
                std::os::unix::fs::symlink(path, link).unwrap();
                println!("cargo:rustc-link-search=native={out}");
            }
        }
    }
    println!("cargo:rustc-link-lib=gdal");
}
