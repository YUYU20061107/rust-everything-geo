// Safe outer interface to the small subset of GDAL's stable C API that we use.
// Each band buffer has exactly width*height elements, in the requested native type.
// Dataset owns the handle; band, mask, and projection references do not outlive it.
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr::null_mut;
type Handle = *mut c_void;
type Res<T> = Result<T, String>;
const BYTE: i32 = 1;
const UINT16: i32 = 2;
const FLOAT64: i32 = 7;
extern "C" {
    fn GDALAllRegister();
    fn GDALVersionInfo(s: *const c_char) -> *const c_char;
    fn GDALOpen(path: *const c_char, access: c_int) -> Handle;
    fn GDALClose(ds: Handle) -> c_int;
    fn GDALGetRasterXSize(ds: Handle) -> c_int;
    fn GDALGetRasterYSize(ds: Handle) -> c_int;
    fn GDALGetRasterCount(ds: Handle) -> c_int;
    fn GDALGetRasterBand(ds: Handle, index: c_int) -> Handle;
    fn GDALGetDescription(obj: Handle) -> *const c_char;
    fn GDALGetRasterColorInterpretation(b: Handle) -> c_int;
    fn GDALGetRasterDataType(b: Handle) -> c_int;
    fn GDALGetMaskBand(b: Handle) -> Handle;
    fn GDALGetMaskFlags(b: Handle) -> c_int;
    fn GDALGetRasterScale(b: Handle, ok: *mut c_int) -> f64;
    fn GDALGetRasterOffset(b: Handle, ok: *mut c_int) -> f64;
    fn GDALGetRasterNoDataValue(b: Handle, ok: *mut c_int) -> f64;
    fn GDALSetRasterNoDataValue(b: Handle, v: f64) -> c_int;
    fn GDALGetMetadataItem(h: Handle, name: *const c_char, domain: *const c_char) -> *const c_char;
    fn GDALSetMetadataItem(
        h: Handle,
        name: *const c_char,
        value: *const c_char,
        domain: *const c_char,
    ) -> c_int;
    fn GDALGetProjectionRef(ds: Handle) -> *const c_char;
    fn GDALSetProjection(ds: Handle, s: *const c_char) -> c_int;
    fn GDALGetGeoTransform(ds: Handle, g: *mut f64) -> c_int;
    fn GDALSetGeoTransform(ds: Handle, g: *mut f64) -> c_int;
    fn GDALGetDriverByName(s: *const c_char) -> Handle;
    fn GDALCreate(
        drv: Handle,
        path: *const c_char,
        x: c_int,
        y: c_int,
        n: c_int,
        t: c_int,
        opts: *mut *mut c_char,
    ) -> Handle;
    fn GDALRasterIO(
        b: Handle,
        rw: c_int,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        data: *mut c_void,
        bw: c_int,
        bh: c_int,
        t: c_int,
        px: c_int,
        line: c_int,
    ) -> c_int;
}
fn require(h: Handle, what: &str) -> Res<Handle> {
    if h.is_null() {
        Err(format!("GDAL missing {what}"))
    } else {
        Ok(h)
    }
}
fn check(code: i32, what: &str) -> Res<()> {
    if code != 0 {
        Err(format!("GDAL failed: {what}"))
    } else {
        Ok(())
    }
}
struct Dataset(Handle);
impl Drop for Dataset {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GDALClose(self.0);
            }
        }
    }
}
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub dim: usize,
    pub transform: [f64; 6],
    projection: CString,
    pub area_or_point: &'static str,
    pub scales: Vec<f64>,
    pub offsets: Vec<f64>,
    pub samples: Vec<f64>,
    pub valid: Vec<bool>,
}
fn path(s: &str) -> Res<CString> {
    CString::new(s).map_err(|_| "invalid filename".into())
}
impl Image {
    pub fn load(file: &str) -> Res<Self> {
        let file = path(file)?;
        unsafe {
            GDALAllRegister();
            let version = GDALVersionInfo(b"VERSION_NUM\0".as_ptr().cast());
            if version.is_null()
                || CStr::from_ptr(version)
                    .to_string_lossy()
                    .parse::<i32>()
                    .unwrap_or(0)
                    < 3070000
            {
                return Err("GDAL >= 3.7 required".into());
            }
            let ds = Dataset(require(GDALOpen(file.as_ptr(), 0), "input dataset")?);
            let (w, h, d) = (
                GDALGetRasterXSize(ds.0),
                GDALGetRasterYSize(ds.0),
                GDALGetRasterCount(ds.0),
            );
            if w <= 0 || h <= 0 || d <= 0 {
                return Err("empty raster".into());
            }
            let n = (w as usize)
                .checked_mul(h as usize)
                .ok_or("invalid dimensions")?;
            let dim = d as usize;
            if n.checked_mul(dim).ok_or("sample overflow")? > 32_000_000 {
                return Err("v0 in-memory limit: 32 million band samples; crop the input".into());
            }
            let mut transform = [0.; 6];
            check(
                GDALGetGeoTransform(ds.0, transform.as_mut_ptr()),
                "input has no affine transform",
            )?;
            let det = transform[1] * transform[5] - transform[2] * transform[4];
            if transform.iter().any(|v| !v.is_finite()) || !det.is_finite() || det == 0. {
                return Err("invalid affine transform".into());
            }
            let p = GDALGetProjectionRef(ds.0);
            if p.is_null() || *p == 0 {
                return Err("input has no CRS".into());
            }
            let projection = CStr::from_ptr(p).to_owned();
            let tag =
                GDALGetMetadataItem(ds.0, b"AREA_OR_POINT\0".as_ptr().cast(), std::ptr::null());
            let area_or_point = if tag.is_null() {
                "Area"
            } else {
                match CStr::from_ptr(tag).to_bytes() {
                    b"Point" => "Point",
                    b"Area" => "Area",
                    _ => return Err("invalid AREA_OR_POINT".into()),
                }
            };
            // Only reject positively identified non-spectral inputs. Filenames
            // and the magnitude of pixel values are not semantic metadata.
            if dim == 2 {
                let mut provenance = true;
                for (i, name) in ["scene_index", "shared_count"].iter().enumerate() {
                    let b = require(GDALGetRasterBand(ds.0, i as i32 + 1), "band")?;
                    let description = GDALGetDescription(b);
                    provenance &= !description.is_null()
                        && CStr::from_ptr(description).to_bytes() == name.as_bytes();
                }
                if provenance {
                    return Err("provenance raster (scene_index, shared_count) is not a spectral image; use the paired spectral GeoTIFF".into());
                }
            }
            let mut scales = Vec::with_capacity(dim);
            let mut offsets = Vec::with_capacity(dim);
            let mut samples = vec![0.; n * dim];
            let mut valid = vec![true; n];
            let mut values = vec![0.0f64; n];
            let mut mask = vec![255u8; n];
            for i in 0..dim {
                let b = require(GDALGetRasterBand(ds.0, (i + 1) as i32), "band")?;
                const GCI_ALPHA_BAND: c_int = 6;
                if GDALGetRasterColorInterpretation(b) == GCI_ALPHA_BAND {
                    return Err(format!("band {} is an alpha channel, not a spectral feature; convert alpha to a validity mask and select spectral bands", i+1));
                }
                let (mut has_scale, mut has_offset) = (0, 0);
                let scale = GDALGetRasterScale(b, &mut has_scale);
                let offset = GDALGetRasterOffset(b, &mut has_offset);
                let scale = if has_scale == 0 { 1.0 } else { scale };
                let offset = if has_offset == 0 { 0.0 } else { offset };
                if !scale.is_finite() || !offset.is_finite() {
                    return Err(format!("non-finite GDAL scale/offset on band {}", i + 1));
                }
                scales.push(scale);
                offsets.push(offset);
                if !matches!(GDALGetRasterDataType(b), 1..=7 | 14 | 15) {
                    return Err(
                        "unsupported input: use real 8/16/32-bit integers or float data".into(),
                    );
                }
                check(
                    GDALRasterIO(
                        b,
                        0,
                        0,
                        0,
                        w,
                        h,
                        values.as_mut_ptr().cast(),
                        w,
                        h,
                        FLOAT64,
                        0,
                        0,
                    ),
                    "read band",
                )?;
                let use_mask = GDALGetMaskFlags(b) & 1 == 0;
                if use_mask {
                    let m = require(GDALGetMaskBand(b), "mask band")?;
                    check(
                        GDALRasterIO(m, 0, 0, 0, w, h, mask.as_mut_ptr().cast(), w, h, BYTE, 0, 0),
                        "read mask",
                    )?;
                }
                let mut has = 0;
                let nodata = GDALGetRasterNoDataValue(b, &mut has);
                for j in 0..n {
                    let v = values[j];
                    if !v.is_finite() || (has != 0 && v == nodata) || (use_mask && mask[j] == 0) {
                        valid[j] = false;
                    }
                    samples[j * dim + i] = v;
                }
            }
            Ok(Self {
                width: w,
                height: h,
                dim,
                transform,
                projection,
                area_or_point,
                scales,
                offsets,
                samples,
                valid,
            })
        }
    }
    pub fn save(&self, file: &str, classes: &mut [u16]) -> Res<()> {
        if classes.len() != self.valid.len() {
            return Err("invalid result shape".into());
        }
        let file = path(file)?;
        unsafe {
            let drv = require(
                GDALGetDriverByName(b"GTiff\0".as_ptr().cast()),
                "GTiff driver",
            )?;
            let (w, h) = (self.width, self.height);
            let mut ds = Dataset(require(
                GDALCreate(drv, file.as_ptr(), w, h, 1, UINT16, null_mut()),
                "output",
            )?);
            let role = path(self.area_or_point)?;
            check(
                GDALSetMetadataItem(
                    ds.0,
                    b"AREA_OR_POINT\0".as_ptr().cast(),
                    role.as_ptr(),
                    std::ptr::null(),
                ),
                "write AREA_OR_POINT",
            )?;
            let mut transform = self.transform;
            check(
                GDALSetGeoTransform(ds.0, transform.as_mut_ptr()),
                "write affine",
            )?;
            check(
                GDALSetProjection(ds.0, self.projection.as_ptr()),
                "write CRS",
            )?;
            let b = require(GDALGetRasterBand(ds.0, 1), "output band")?;
            check(GDALSetRasterNoDataValue(b, 0.), "write nodata")?;
            check(
                GDALRasterIO(
                    b,
                    1,
                    0,
                    0,
                    w,
                    h,
                    classes.as_mut_ptr().cast(),
                    w,
                    h,
                    UINT16,
                    0,
                    0,
                ),
                "write labels",
            )?;
            let handle = std::mem::replace(&mut ds.0, null_mut());
            check(GDALClose(handle), "flush output")
        }
    }
}
