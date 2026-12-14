// CLI black-box tests. Input fixture generation is not required to run these.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
#[allow(dead_code)]
#[path = "../src/raster.rs"]
mod raster;
struct Work(PathBuf);
impl Work {
    fn new(name: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("cli-{}-{name}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        Self(base)
    }
    fn output(&self) -> PathBuf {
        self.0.join("classified.tif")
    }
    fn report(&self) -> PathBuf {
        self.0.join("classified.tif.json")
    }
    fn run(&self, input: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_geo-classify"))
            .arg(Path::new("fixtures").join(input))
            .arg(self.output())
            .args(args)
            .output()
            .unwrap()
    }
    fn assert_success(&self, input: &str, args: &[&str]) -> String {
        let result = self.run(input, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(self.report()).unwrap(), result.stdout);
        String::from_utf8(result.stdout).unwrap()
    }
    fn pixels(&self) -> Vec<u16> {
        let out = raster::Image::load(self.output().to_str().unwrap()).unwrap();
        assert_eq!((out.width, out.height, out.dim), (4, 3, 1));
        assert_eq!(
            out.transform,
            [113.25, 0.001, 0.0001, 23.1, -0.0001, -0.001]
        );
        for (i, &v) in out.samples.iter().enumerate() {
            assert_eq!(out.valid[i], v != 0.)
        }
        out.samples.iter().map(|v| *v as u16).collect()
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn two_band_reproducible() {
    let a = Work::new("original");
    let b = Work::new("copy");
    let args = ["--k", "3"];
    let report = a.assert_success("two-band.tif", &args);
    assert_eq!(report, b.assert_success("two-band.tif", &args));
    assert!(report.contains("\"nodata_pixels\":3,\"valid_pixels\":9"));
    assert!(report.contains("\"pixel_counts\":[3, 3, 3]"));
    assert_eq!(a.pixels(), [0, 1, 1, 1, 3, 3, 2, 2, 2, 0, 3, 0]);
    assert_eq!(a.pixels(), b.pixels());
}
#[test]
fn merge_changes_labels_not_nodata() {
    let w = Work::new("merge");
    let report = w.assert_success("two-band.tif", &["--k", "3", "--merge", "3:2"]);
    assert!(report.contains("\"pixel_counts_before_merge\":[3, 3, 3]"));
    assert!(report.contains("\"pixel_counts\":[3, 6, 0]"));
    assert_eq!(w.pixels(), [0, 1, 1, 1, 2, 2, 2, 2, 2, 0, 2, 0]);
}
#[test]
fn single_band_and_iteration_limit() {
    let w = Work::new("one");
    let report = w.assert_success("one-band.tif", &["--k", "2", "--max-iter", "1"]);
    assert!(report.contains("\"converged\":true"));
    assert_eq!(w.pixels(), [0, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 0]);
}
#[test]
fn no_overwrite() {
    let w = Work::new("guard");
    fs::write(w.report(), "sentinel").unwrap();
    assert!(!w.run("two-band.tif", &["--k", "3"]).status.success());
    assert!(!w.output().exists());
    assert_eq!(fs::read_to_string(w.report()).unwrap(), "sentinel");
    fs::write(w.output(), "untouched").unwrap();
    assert!(!w.run("two-band.tif", &["--k", "3"]).status.success());
    assert_eq!(fs::read_to_string(w.output()).unwrap(), "untouched");
}
#[test]
fn bad_inputs_no_files() {
    let w = Work::new("bad");
    for (file, args) in [
        ("all-nodata.tif", vec!["--k", "1"]),
        ("one-band.tif", vec!["--k", "3"]),
        ("one-band.tif", vec!["--k", "0"]),
        ("two-band.tif", vec!["--k", "3", "--merge", "1:2,2:1"]),
        ("two-band.tif", vec!["--k", "3", "--merge", "1:0"]),
    ] {
        assert!(!w.run(file, &args).status.success());
        assert!(!w.output().exists() && !w.report().exists());
    }
}

#[test]
fn explicit_mask_and_nodata_are_combined() {
    let w = Work::new("mask");
    let report = w.assert_success("masked.tif", &["--k", "2"]);
    assert!(report.contains("\"nodata_pixels\":2,\"valid_pixels\":10"));
    assert_eq!(w.pixels(), [0, 1, 0, 2, 2, 2, 2, 2, 2, 2, 2, 2]);
}

#[test]
fn metadata_requires_explicit_choice() {
    let w = Work::new("require-mode");
    let refusal = w.run("scaled.tif", &["--k", "2"]);
    assert_eq!(refusal.status.code(), Some(2));
    let error = String::from_utf8(refusal.stderr).unwrap();
    assert!(error.contains("--sample-values raw") && error.contains("--sample-values physical"));
    assert!(!w.output().exists() && !w.report().exists());
    let report = w.assert_success("one-band.tif", &["--k", "2"]);
    assert!(report.contains(r#""sample_values":"raw","sample_policy":"identity-only""#));
}
#[test]
fn calibrated_vs_raw_exact_labels() {
    let a = Work::new("raw");
    let b = Work::new("physical");
    let raw = a.assert_success("scaled.tif", &["--k", "2", "--sample-values", "raw"]);
    let phys = b.assert_success("scaled.tif", &["--k", "2", "--sample-values", "physical"]);
    for report in [&raw, &phys] {
        assert!(report.contains(
            r#""sample_policy":"explicit","band_scales":[0.01, 1.0],"band_offsets":[-1.0, 10.0]"#
        ));
        assert!(report.contains(r#""nodata_pixels":4,"valid_pixels":8"#));
    }
    assert!(raw.contains(r#""sample_values":"raw""#));
    assert!(phys.contains(r#""sample_values":"physical""#));
    assert!(raw.contains(r#""centers_before_merge":[[0.0, 5.0], [100.0, 5.0]]"#));
    assert!(phys.contains(r#""centers_before_merge":[[-0.5, 10.0], [-0.5, 20.0]]"#));
    assert_eq!(a.pixels(), [1, 1, 2, 2, 1, 1, 2, 2, 0, 0, 0, 0]);
    assert_eq!(b.pixels(), [1, 2, 1, 2, 1, 2, 1, 2, 0, 0, 0, 0]);
}

#[test]
fn refuse_invalid_gdal_metadata_and_conversion_overflow() {
    let w = Work::new("malformed");
    let vrt = w.0.join("broken.vrt");
    for (metadata, mode, reason) in [
        ("<Offset>nan</Offset>", "raw", "non-finite GDAL"),
        ("<Scale>inf</Scale>", "physical", "non-finite GDAL"),
        (
            "<Scale>1e308</Scale>",
            "physical",
            "non-finite physical sample",
        ),
        ("<Offset>2</Offset>", "", "--sample-values raw"),
    ] {
        fs::write(
            &vrt,
            format!(
                r#"<VRTDataset rasterXSize="4" rasterYSize="3">
        <SRS>EPSG:4326</SRS><GeoTransform>100,0.001,0,20,0,-0.001</GeoTransform>
        <VRTRasterBand dataType="Float32" band="1">{metadata}<NoDataValue>-9999</NoDataValue>
        <SimpleSource><SourceFilename relativeToVRT="1">../../fixtures/one-band.tif</SourceFilename>
        <SourceBand>1</SourceBand></SimpleSource></VRTRasterBand></VRTDataset>"#
            ),
        )
        .unwrap();
        let mut args = vec!["--k", "1"];
        if !mode.is_empty() {
            args.extend(["--sample-values", mode]);
        }
        let result = w.run(vrt.to_str().unwrap(), &args);
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(
            !result.status.success() && stderr.contains(reason),
            "{metadata} {stderr}"
        );
        assert!(!w.output().exists() && !w.report().exists());
    }
}

impl Work {
    // Standalone raw Float64 buffer, not created by the implementation under test.
    fn spectrum(&self, values: &[f64]) -> String {
        let mut data = Vec::new();
        for v in values {
            data.extend(v.to_le_bytes());
        }
        fs::write(self.0.join("data.raw"), data).unwrap();
        let vrt = self.0.join("samples.vrt");
        fs::write(
            &vrt,
            format!(
                r#"<VRTDataset rasterXSize="{}" rasterYSize="1">
    <SRS>EPSG:4326</SRS>
    <GeoTransform>113,0.001,0,23,0,-0.001</GeoTransform>
    <Metadata><MDI key="AREA_OR_POINT">Point</MDI></Metadata>
    <VRTRasterBand dataType="Float64" band="1" subClass="VRTRawRasterBand">
    <SourceFilename relativeToVRT="1">data.raw</SourceFilename>
    <ImageOffset>0</ImageOffset><PixelOffset>8</PixelOffset><LineOffset>{}</LineOffset>
    <ByteOrder>LSB</ByteOrder></VRTRasterBand></VRTDataset>"#,
                values.len(),
                values.len() * 8
            ),
        )
        .unwrap();
        vrt.to_str().unwrap().to_owned()
    }
}
#[test]
fn unstable_limit_fails_and_retry_reaches_fixed_point() {
    let w = Work::new("unstable");
    let input = w.spectrum(&[0., 5., 5.25, 10., 10.]);
    // First partition: [0,5] [5.25,10,10]. Updated mean boundary is
    // 5.4583..., so 5.25 must switch groups before publication.
    let rejected = w.run(&input, &["--k", "2", "--max-iter", "1"]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("did not converge"));
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 2);
    let report = w.assert_success(&input, &["--k", "2", "--max-iter", "2"]);
    assert!(report.contains(r#""fixed_point_verified":true"#));
    let result = raster::Image::load(w.output().to_str().unwrap()).unwrap();
    assert_eq!(result.samples, [1., 1., 1., 2., 2.]);
    assert_eq!(result.area_or_point, "Point");
}
#[test]
fn cancellation_and_tiny_distinct_values() {
    let w = Work::new("cancellation");
    let report = w.assert_success(&w.spectrum(&[1e16, 1., -1e16]), &["--k", "1"]);
    assert!(report.contains(r#""centers_before_merge":[[0.3333333333333333]]"#));
    let w = Work::new("underflow");
    let report = w.assert_success(&w.spectrum(&[0., 1e-200]), &["--k", "2"]);
    assert!(report.contains(r#""pixel_counts":[1, 1]"#));
}
#[test]
fn reject_stale_gdal_sidecars() {
    let w = Work::new("stale");
    for suffix in [".msk", ".aux.xml", ".ovr", ".msk.aux.xml"] {
        let artifact = w.0.join(format!("classified.tif{suffix}"));
        fs::write(&artifact, "do not overwrite").unwrap();
        let response = w.run("two-band.tif", &["--k", "2"]);
        assert_eq!(response.status.code(), Some(2));
        assert!(!w.output().exists() && !w.report().exists());
        assert_eq!(fs::read_to_string(&artifact).unwrap(), "do not overwrite");
        fs::remove_file(artifact).unwrap();
    }
}
#[test]
fn competing_publishers_leave_one_whole_pair() {
    let w = Work::new("race");
    let mut children = Vec::new();
    for k in ["2", "3"] {
        children.push(
            Command::new(env!("CARGO_BIN_EXE_geo-classify"))
                .arg("fixtures/two-band.tif")
                .arg(w.output())
                .args(["--k", k])
                .stderr(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    let results: Vec<_> = children
        .into_iter()
        .map(|x| x.wait_with_output().unwrap())
        .collect();
    let successes: Vec<_> = results.iter().filter(|o| o.status.success()).collect();
    assert_eq!(successes.len(), 1);
    assert_eq!(fs::read(w.report()).unwrap(), successes[0].stdout);
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 2);
    let max_id = w.pixels().into_iter().max().unwrap();
    assert!(String::from_utf8_lossy(&successes[0].stdout).contains(&format!(r#""k":{max_id},"#)));
}

#[test]
fn refuse_explicit_provenance_and_alpha_channels() {
    let w = Work::new("non-spectral");
    let vrt = w.0.join("nonspectral.vrt");
    for (description, reason) in [
        (
            r#"<VRTRasterBand dataType="UInt32" band="1"><Description>scene_index</Description></VRTRasterBand>
        <VRTRasterBand dataType="UInt32" band="2"><Description>shared_count</Description></VRTRasterBand>"#,
            "provenance raster",
        ),
        (
            r#"<VRTRasterBand dataType="Byte" band="1"><ColorInterp>Alpha</ColorInterp></VRTRasterBand>"#,
            "alpha channel",
        ),
    ] {
        fs::write(&vrt,format!(r#"<VRTDataset rasterXSize="4" rasterYSize="3">
            <SRS>EPSG:4326</SRS><GeoTransform>113,0.001,0,23,0,-0.001</GeoTransform>{description}</VRTDataset>"#)).unwrap();
        let output = w.run(vrt.to_str().unwrap(), &["--k", "1"]);
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
        assert!(!w.output().exists() && !w.report().exists());
    }
}
