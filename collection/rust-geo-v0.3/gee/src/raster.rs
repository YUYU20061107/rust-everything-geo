use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    path::Path,
    ptr::null,
};
type H = *mut c_void;
extern "C" {
    fn GDALAllRegister();
    fn GDALOpen(file: *const c_char, access: c_int) -> H;
    fn GDALClose(handle: H) -> c_int;
    fn GDALVersionInfo(request: *const c_char) -> *const c_char;
    fn GDALGetRasterXSize(d: H) -> c_int;
    fn GDALGetRasterYSize(d: H) -> c_int;
    fn GDALGetRasterCount(d: H) -> c_int;
    fn GDALGetRasterUnitType(b: H) -> *const c_char;
    fn GDALGetFileList(d: H) -> *mut *mut c_char;
    fn CSLDestroy(list: *mut *mut c_char);
    fn GDALGetGeoTransform(d: H, gt: *mut f64) -> c_int;
    fn GDALSetGeoTransform(d: H, gt: *const f64) -> c_int;
    fn GDALGetProjectionRef(d: H) -> *const c_char;
    fn GDALSetProjection(d: H, w: *const c_char) -> c_int;
    fn GDALSetDescription(object: H, description: *const c_char);
    fn GDALGetRasterBand(d: H, n: c_int) -> H;
    fn GDALGetRasterScale(b: H, ok: *mut c_int) -> f64;
    fn GDALGetRasterOffset(b: H, ok: *mut c_int) -> f64;
    fn GDALGetRasterDataType(b: H) -> c_int;
    fn GDALGetMaskBand(b: H) -> H;
    fn GDALGetRasterNoDataValue(b: H, ok: *mut c_int) -> f64;
    fn GDALSetRasterNoDataValue(b: H, v: f64) -> c_int;
    fn GDALRasterIO(
        b: H,
        rw: c_int,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        data: H,
        bw: c_int,
        bh: c_int,
        t: c_int,
        p: c_int,
        l: c_int,
    ) -> c_int;
    fn GDALGetDriverByName(name: *const c_char) -> H;
    fn GDALCreate(
        driver: H,
        file: *const c_char,
        w: c_int,
        h: c_int,
        n: c_int,
        t: c_int,
        opts: *const *const c_char,
    ) -> H;
    fn GDALFlushCache(d: H) -> c_int;
}
pub type Res<T> = Result<T, String>;
pub const ND: f64 = -9999.;
pub struct Raster(H);
impl Drop for Raster {
    fn drop(&mut self) {
        unsafe {
            let _ = GDALClose(self.0);
        }
    }
}
#[derive(PartialEq, Clone)]
pub struct Grid {
    pub w: i32,
    pub h: i32,
    pub gt: [f64; 6],
    pub wkt: String,
}
fn path(p: &Path) -> Res<CString> {
    CString::new(p.to_str().ok_or("non-UTF8 path")?).map_err(|e| e.to_string())
}
fn check(n: i32) -> Res<()> {
    if n != 0 {
        Err("GDAL operation failed".into())
    } else {
        Ok(())
    }
}
impl Raster {
    pub fn open(p: &Path, expected: Option<&Grid>) -> Res<(Self, Grid)> {
        unsafe {
            let version = CStr::from_ptr(GDALVersionInfo(b"VERSION_NUM\0".as_ptr() as _))
                .to_string_lossy()
                .parse::<u32>()
                .unwrap_or(0);
            if version < 3_070_000 {
                return Err("GDAL 3.7 or newer required".into());
            }
            GDALAllRegister();
            let d = GDALOpen(path(p)?.as_ptr(), 0);
            if d.is_null() {
                return Err(format!("Cannot open {}", p.display()));
            }
            let obj = Self(d);
            if GDALGetRasterCount(d) != 1 {
                return Err(format!("Expected single-band asset: {}", p.display()));
            }
            let mut gt = [0.; 6];
            check(GDALGetGeoTransform(d, gt.as_mut_ptr()))?;
            let wkt = GDALGetProjectionRef(d);
            if wkt.is_null() || CStr::from_ptr(wkt).to_bytes().is_empty() {
                return Err("Missing CRS".into());
            }
            if !gt.iter().all(|x| x.is_finite()) || gt[1] * gt[5] == gt[2] * gt[4] {
                return Err("Invalid affine transform".into());
            }
            let grid = Grid {
                w: GDALGetRasterXSize(d),
                h: GDALGetRasterYSize(d),
                gt,
                wkt: CStr::from_ptr(wkt).to_string_lossy().into_owned(),
            };
            if let Some(g) = expected {
                if g != &grid {
                    return Err(format!(
                        "Grid mismatch: {}. Align dimensions, affine transform and CRS first.",
                        p.display()
                    ));
                }
            }
            Ok((obj, grid))
        }
    }
    pub fn hash_dependencies(&self, hashes: &mut crate::receipt::Inputs) -> Res<()> {
        // GDAL may read an external mask, a world file or PAM metadata.
        // Hash each listed local dependency as well as the main asset.
        unsafe {
            if GDALGetMaskBand(GDALGetRasterBand(self.0, 1)).is_null() {
                return Err("Cannot enumerate mask dependencies".into());
            }
            let files = GDALGetFileList(self.0);
            if files.is_null() {
                return Err("Missing local GDAL file list".into());
            }
            let result = (|| -> Res<()> {
                let mut f = files;
                while !(*f).is_null() {
                    let file = CStr::from_ptr(*f)
                        .to_str()
                        .map_err(|_| "Invalid GDAL filename")?;
                    hashes.add(Path::new(file))?;
                    f = f.add(1);
                }
                Ok(())
            })();
            CSLDestroy(files);
            result
        }
    }
    pub fn unit(&self, stac: &str) -> Res<String> {
        unsafe {
            let raw = GDALGetRasterUnitType(GDALGetRasterBand(self.0, 1));
            let unit = if raw.is_null() {
                ""
            } else {
                CStr::from_ptr(raw)
                    .to_str()
                    .map_err(|_| "Invalid GDAL unit")?
            };
            if !stac.is_empty() && !unit.is_empty() && unit != stac {
                return Err(format!(
                    "Conflicting spectral units: STAC {stac:?}, GDAL {unit:?}"
                ));
            }
            let declared = if unit.is_empty() { stac } else { unit };
            if declared.trim() != declared || declared.chars().any(char::is_control) {
                return Err("Unusable unit metadata".into());
            }
            Ok(declared.to_string())
        }
    }
    pub fn check_stac_nodata(&self, encoded: &str) -> Res<()> {
        if encoded.is_empty() {
            return Ok(());
        }
        let declared = encoded.parse::<f64>().map_err(|_| "Invalid STAC NoData")?;
        let mut ok = 0;
        let file = unsafe { GDALGetRasterNoDataValue(GDALGetRasterBand(self.0, 1), &mut ok) };
        if ok == 0 || !(file == declared || (file.is_nan() && declared.is_nan())) {
            return Err("STAC NoData is absent or different in GDAL: reconcile the raster and catalog before paired compositing".into());
        }
        Ok(())
    }
    pub fn check_paired_asset(&self, asset: &str) -> Res<()> {
        let b = unsafe { GDALGetRasterBand(self.0, 1) };
        let (mut has_scale, mut has_offset) = (0, 0);
        let scale = unsafe { GDALGetRasterScale(b, &mut has_scale) };
        let offset = unsafe { GDALGetRasterOffset(b, &mut has_offset) };
        if (has_scale != 0 && scale != 1.) || (has_offset != 0 && offset != 0.) {
            return Err(format!("Asset {asset}: nonidentity GDAL scale/offset. Pre-scale spectra to comparable units and use unscaled categorical QA before paired compositing."));
        }
        // Byte through Float64; Int8 and Float16. Complex values would lose
        // their imaginary component; 64-bit ints can exceed 53 significant bits.
        match unsafe { GDALGetRasterDataType(GDALGetRasterBand(self.0, 1)) } {
            1..=7 | 14 | 15 => Ok(()),
            _ => Err("Paired mode needs real Float16/32/64 or <=32-bit integer input".into()),
        }
    }
    pub fn create(p: &Path, g: &Grid) -> Res<Self> {
        Self::new_output(p, g, &["median"], 6, ND)
    }
    pub fn spectrum(p: &Path, g: &Grid, labels: [&str; 2]) -> Res<Self> {
        Self::new_output(p, g, &labels, 7, ND)
    }
    pub fn provenance(p: &Path, g: &Grid) -> Res<Self> {
        Self::new_output(p, g, &["scene_index", "shared_count"], 4, 0.)
    }
    // GDAL type codes: 6 Float32, 7 Float64, 4 UInt32.
    fn new_output(p: &Path, g: &Grid, labels: &[&str], dtype: i32, nodata: f64) -> Res<Self> {
        unsafe {
            let driver = GDALGetDriverByName(b"GTiff\0".as_ptr() as _);
            if driver.is_null() {
                return Err("Missing GTiff driver".into());
            }
            let d = GDALCreate(
                driver,
                path(p)?.as_ptr(),
                g.w,
                g.h,
                labels.len() as i32,
                dtype,
                null(),
            );
            if d.is_null() {
                return Err("Could not create output".into());
            }
            let obj = Self(d);
            check(GDALSetGeoTransform(d, g.gt.as_ptr()))?;
            check(GDALSetProjection(
                d,
                CString::new(g.wkt.as_bytes()).unwrap().as_ptr(),
            ))?;
            for (i, label) in labels.iter().enumerate() {
                let b = GDALGetRasterBand(d, (i + 1) as i32);
                check(GDALSetRasterNoDataValue(b, nodata))?;
                GDALSetDescription(b, CString::new(*label).map_err(|e| e.to_string())?.as_ptr());
            }
            Ok(obj)
        }
    }
    pub fn read(&self, y: i32, buf: &mut [f64], mask: &mut [u8]) -> Res<()> {
        unsafe {
            let b = GDALGetRasterBand(self.0, 1);
            let m = GDALGetMaskBand(b);
            if m.is_null() {
                return Err("Cannot read mask".into());
            }
            let n = buf.len() as i32;
            assert_eq!(mask.len(), buf.len());
            check(GDALRasterIO(
                b,
                0,
                0,
                y,
                n,
                1,
                buf.as_mut_ptr() as H,
                n,
                1,
                7,
                0,
                0,
            ))?;
            check(GDALRasterIO(
                m,
                0,
                0,
                y,
                n,
                1,
                mask.as_mut_ptr() as H,
                n,
                1,
                1,
                0,
                0,
            ))?;
            let mut ok = 0;
            let nd = GDALGetRasterNoDataValue(b, &mut ok);
            for (v, &flag) in buf.iter_mut().zip(mask.iter()) {
                if flag == 0 || (ok != 0 && *v == nd) {
                    *v = f64::NAN
                }
            }
            Ok(())
        }
    }
    pub fn write(&self, band: i32, y: i32, buf: &mut [f64]) -> Res<()> {
        unsafe {
            let n = buf.len() as i32;
            check(GDALRasterIO(
                GDALGetRasterBand(self.0, band),
                1,
                0,
                y,
                n,
                1,
                buf.as_mut_ptr() as H,
                n,
                1,
                7,
                0,
                0,
            ))
        }
    }
    pub fn finish(self) -> Res<()> {
        unsafe {
            check(GDALFlushCache(self.0))?;
            let code = GDALClose(self.0);
            std::mem::forget(self);
            check(code)
        }
    }
}
