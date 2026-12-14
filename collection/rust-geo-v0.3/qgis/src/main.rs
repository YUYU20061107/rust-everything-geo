//! Local-only polygon overlay. No shells or subprocesses at runtime.
//! All handles passed to the C ABI are owned by Dataset, Geometry, or Feature;
//! no borrowed layer or geometry outlives its owner. See GDAL vector C API.
use std::{
    env,
    ffi::{c_void, CStr, CString},
    fs,
    os::raw::{c_char, c_int},
    path::{Path, PathBuf},
    ptr,
};
type H = *mut c_void;
type List = *const *const c_char;
type Res<T> = Result<T, String>;
const EMPTY: H = ptr::null_mut();
const NIL: List = ptr::null();
const MULTIPOLYGON: i32 = 6;
const USAGE:&str="geo-vector SOURCE MASK ZONES EPSG_CODE OUTPUT.gpkg\nExample: geo-vector examples/source.geojson examples/mask.geojson examples/zones.geojson 3857 result.gpkg\nInputs: single-layer local GeoJSON or GPKG, 2D valid polygons, defined CRS. Output must be new. Summary contains planar sum and union, not geodesic area.";
extern "C" {
    fn GDALAllRegister();
    fn GDALVersionInfo(key: *const c_char) -> *const c_char;
    fn GDALOpenEx(path: *const c_char, flags: u32, drivers: List, opts: List, others: List) -> H;
    fn GDALClose(db: H) -> c_int;
    fn GDALDatasetGetLayerCount(db: H) -> c_int;
    fn GDALDatasetGetLayer(db: H, i: c_int) -> H;
    fn GDALGetDriverByName(name: *const c_char) -> H;
    fn GDALCreate(
        driver: H,
        name: *const c_char,
        x: c_int,
        y: c_int,
        bands: c_int,
        kind: c_int,
        options: List,
    ) -> H;
    fn GDALDatasetCreateLayer(db: H, name: *const c_char, srs: H, kind: c_int, opts: List) -> H;
    fn GDALVectorTranslateOptionsNew(args: *mut *mut c_char, binary: H) -> H;
    fn GDALVectorTranslateOptionsFree(opt: H);
    fn GDALVectorTranslate(
        dest: *const c_char,
        dest_ds: H,
        n: c_int,
        src: *mut H,
        opt: H,
        err: *mut c_int,
    ) -> H;
    fn OGR_L_GetSpatialRef(layer: H) -> H;
    fn OSRIsProjected(srs: H) -> c_int;
    fn OSRIsGeographic(srs: H) -> c_int;
    fn OSRGetAxesCount(srs: H) -> c_int;
    fn OSRGetLinearUnits(srs: H, name: *mut *mut c_char) -> f64;
    fn OSRGetAngularUnits(srs: H, name: *mut *mut c_char) -> f64;
    fn OSRIsSame(a: H, b: H) -> c_int;
    fn OSRGetDataAxisToSRSAxisMapping(srs: H, count: *mut c_int) -> *const c_int;
    fn OSRGetAxis(srs: H, key: *const c_char, i: c_int, orientation: *mut c_int) -> *const c_char;
    fn OGR_G_GetEnvelope(g: H, envelope: *mut Envelope);
    fn OGR_F_Create(def: H) -> H;
    fn OGR_F_SetFrom(dst: H, src: H, forgiving: c_int) -> c_int;
    fn OGR_F_SetGeometry(dst: H, src: H) -> c_int;
    fn OGR_L_CreateFeature(layer: H, feature: H) -> c_int;
    fn OGR_L_CreateField(layer: H, def: H, approx: c_int) -> c_int;
    fn OGR_G_CreateGeometry(kind: c_int) -> H;
    fn OGR_G_DestroyGeometry(g: H);
    fn OGR_G_AddGeometry(collection: H, child: H) -> c_int;
    fn OGR_G_GetGeometryCount(collection: H) -> c_int;
    fn OGR_G_GetGeometryRef(collection: H, i: c_int) -> H;
    fn OGR_G_UnaryUnion(g: H) -> H;
    fn OGR_L_ResetReading(layer: H);
    fn OGR_L_GetNextFeature(layer: H) -> H;
    fn OGR_F_GetGeometryRef(feature: H) -> H;
    fn OGR_F_Destroy(feature: H);
    fn OGR_G_GetGeometryType(geom: H) -> c_int;
    fn OGR_G_IsValid(geom: H) -> c_int;
    fn OGR_G_IsEmpty(geom: H) -> c_int;
    fn OGR_G_Area(geom: H) -> f64;
    fn OGR_L_Clip(a: H, b: H, out: H, opt: List, progress: H, user: H) -> c_int;
    fn OGR_L_Intersection(a: H, b: H, out: H, opt: List, progress: H, user: H) -> c_int;
    fn OGR_L_GetLayerDefn(layer: H) -> H;
    fn OGR_FD_GetFieldCount(def: H) -> c_int;
    fn OGR_FD_GetFieldDefn(def: H, i: c_int) -> H;
    fn OGR_Fld_GetType(field: H) -> c_int;
    fn CPLGetLastErrorMsg() -> *const c_char;
    fn CPLGetLastErrorType() -> c_int;
    fn CPLErrorReset();
}
fn c(s: &str) -> CString {
    CString::new(s).expect("CLI and generated strings do not contain NUL")
}
fn fail(task: &str) -> String {
    let msg = unsafe { CStr::from_ptr(CPLGetLastErrorMsg()).to_string_lossy() };
    format!("{task}: {msg}")
}
fn valid(h: H, msg: &str) -> Res<H> {
    if h.is_null() {
        Err(fail(msg))
    } else {
        Ok(h)
    }
}
fn strings(values: &[&str]) -> (Vec<CString>, Vec<*const c_char>) {
    let v = values.iter().map(|s| c(s)).collect::<Vec<_>>();
    let ptrs = v
        .iter()
        .map(|s| s.as_ptr())
        .chain(std::iter::once(ptr::null()))
        .collect();
    (v, ptrs)
}
struct Dataset(H);
impl Drop for Dataset {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GDALClose(self.0);
            }
        }
    }
}
impl Dataset {
    fn open(path: &str) -> Res<Self> {
        if !Path::new(path).is_file() {
            return Err(format!("not a local file: {path}"));
        }
        let (_drv, p) = strings(&["GeoJSON", "GPKG"]);
        unsafe {
            CPLErrorReset();
            let db = Self(valid(
                GDALOpenEx(c(path).as_ptr(), 4 | 64, p.as_ptr(), NIL, NIL),
                "open vector",
            )?);
            if GDALDatasetGetLayerCount(db.0) != 1 {
                return Err(format!("{path}: exactly one layer required"));
            }
            let srs = OGR_L_GetSpatialRef(db.layer()?);
            validate_crs(srs, path)?;
            Ok(db)
        }
    }
    fn create(driver: &str, path: &str) -> Res<Self> {
        unsafe {
            let d = valid(
                GDALGetDriverByName(c(driver).as_ptr()),
                "driver unavailable",
            )?;
            Ok(Self(valid(
                GDALCreate(d, c(path).as_ptr(), 0, 0, 0, 0, NIL),
                "create dataset",
            )?))
        }
    }
    fn layer(&self) -> Res<H> {
        unsafe { valid(GDALDatasetGetLayer(self.0, 0), "access layer") }
    }
    fn add(&self, name: &str, srs: H) -> Res<H> {
        unsafe {
            valid(
                GDALDatasetCreateLayer(self.0, c(name).as_ptr(), srs, MULTIPOLYGON, NIL),
                "create polygon layer",
            )
        }
    }
    fn finish(mut self) -> Res<()> {
        let h = std::mem::replace(&mut self.0, EMPTY);
        if unsafe { GDALClose(h) } == 0 {
            Ok(())
        } else {
            Err(fail("close output"))
        }
    }
}
struct Feature(H);
impl Drop for Feature {
    fn drop(&mut self) {
        unsafe { OGR_F_Destroy(self.0) }
    }
}
#[repr(C)]
#[derive(Default)]
struct Envelope {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

struct Angular {
    longitude_axis: usize,
    half_turn: f64,
}
impl Angular {
    fn for_layer(layer: H) -> Res<Option<Self>> {
        unsafe {
            let srs = OGR_L_GetSpatialRef(layer);
            validate_crs(srs, "layer")?;
            if OSRIsGeographic(srs) == 0 {
                return Ok(None);
            }
            let unit = OSRGetAngularUnits(srs, ptr::null_mut());
            let mut count = 0;
            let mapping = OSRGetDataAxisToSRSAxisMapping(srs, &mut count);
            if mapping.is_null() || count != 2 || !unit.is_finite() || unit <= 0.0 {
                return Err("unknown geographic axes or units".into());
            }
            let mut roles = [0; 2];
            for (i, axis) in roles.iter_mut().enumerate() {
                let n = (*mapping.add(i)).unsigned_abs();
                if !(1..=2).contains(&n)
                    || OSRGetAxis(srs, ptr::null(), n as i32 - 1, axis).is_null()
                {
                    return Err("invalid geographic axis mapping".into());
                }
            }
            // OAO_North=1, South=2, East=3, West=4. Bounds are symmetric.
            let lon = match roles {
                [3 | 4, 1 | 2] => 0,
                [1 | 2, 3 | 4] => 1,
                _ => return Err("unrecognized geographic axis orientation".into()),
            };
            Ok(Some(Self {
                longitude_axis: lon,
                half_turn: std::f64::consts::PI / unit,
            }))
        }
    }
    fn check(&self, g: H) -> Res<()> {
        unsafe {
            if OGR_G_GetGeometryType(g) == MULTIPOLYGON {
                for i in 0..OGR_G_GetGeometryCount(g) {
                    self.check(valid(OGR_G_GetGeometryRef(g, i), "missing polygon")?)?;
                }
                return Ok(());
            }
            let mut b = Envelope::default();
            OGR_G_GetEnvelope(g, &mut b);
            let [(west, east), (south, north)] = if self.longitude_axis == 0 {
                [(b.min_x, b.max_x), (b.min_y, b.max_y)]
            } else {
                [(b.min_y, b.max_y), (b.min_x, b.max_x)]
            };
            let limit = self.half_turn * (1.0 + 1e-12);
            if west < -limit || east > limit || south < -limit / 2. || north > limit / 2. {
                return Err("out-of-range geographic coordinates; check CRS and axis order".into());
            }
            if east - west > limit {
                return Err("longitude span > 180 degrees; split antimeridian or large polygons before overlay".into());
            }
        }
        Ok(())
    }
}
fn inspect(layer: H, tag: &str) -> Res<(usize, f64)> {
    let mut n = 0;
    let mut area = 0.;
    let angular = Angular::for_layer(layer)?;
    unsafe {
        let def = OGR_L_GetLayerDefn(layer);
        for i in 0..OGR_FD_GetFieldCount(def) {
            let kind = OGR_Fld_GetType(OGR_FD_GetFieldDefn(def, i));
            if !matches!(kind, 0 | 2 | 4 | 9 | 11 | 12) {
                return Err(format!(
                    "{tag}: field {i} has unsupported type {kind}; use flat scalar attributes"
                ));
            }
        }
        OGR_L_ResetReading(layer);
        loop {
            CPLErrorReset();
            let raw = OGR_L_GetNextFeature(layer);
            if raw.is_null() {
                if CPLGetLastErrorType() >= 3 {
                    return Err(fail("reading features"));
                }
                break;
            }
            let f = Feature(raw);
            n += 1;
            let g = OGR_F_GetGeometryRef(f.0);
            if g.is_null()
                || !matches!(OGR_G_GetGeometryType(g), 3 | 6)
                || OGR_G_IsEmpty(g) != 0
                || OGR_G_IsValid(g) == 0
            {
                return Err(format!("{tag}: feature {n} invalid; require nonempty, valid, 2D Polygon or MultiPolygon"));
            }
            if let Some(ref geo) = angular {
                geo.check(g)
                    .map_err(|e| format!("{tag}: feature {n}: {e}"))?
            }
            let a = OGR_G_Area(g);
            if !a.is_finite() || a <= 0.0 {
                return Err(format!("{tag}: feature {n} has zero or nonfinite area"));
            }
            area += a;
            if !area.is_finite() {
                return Err(format!("{tag}: nonfinite area"));
            }
        }
        OGR_L_ResetReading(layer);
    }
    Ok((n, area))
}
fn validate_crs(srs: H, label: &str) -> Res<()> {
    if srs.is_null()
        || unsafe {
            OSRGetAxesCount(srs) != 2 || (OSRIsProjected(srs) == 0 && OSRIsGeographic(srs) == 0)
        }
    {
        return Err(format!(
            "{label}: require defined horizontal 2D projected or geographic CRS"
        ));
    }
    Ok(())
}
fn units(srs: H, code: u32) -> Res<String> {
    validate_crs(srs, "target")?;
    let mut name = ptr::null_mut();
    let (kind, scale_name, factor, caveat) = unsafe {
        if OSRIsProjected(srs) != 0 {
            (
                "projected",
                "metres_per_unit",
                OSRGetLinearUnits(srs, &mut name),
                if code == 3857 {
                    "web_mercator_distortion"
                } else {
                    "projection_dependent"
                },
            )
        } else {
            (
                "geographic",
                "radians_per_unit",
                OSRGetAngularUnits(srs, &mut name),
                "angular_not_ground_area",
            )
        }
    };
    if name.is_null() || !factor.is_finite() || factor <= 0.0 {
        return Err("unknown CRS units".into());
    }
    let name = unsafe { CStr::from_ptr(name) }
        .to_str()
        .map_err(|_| "invalid unit name")?;
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err("unsupported unit name".into());
    }
    Ok(format!(
        r#""area_model":"planar","crs_kind":"{kind}","axis_unit":"{name}","{scale_name}":{factor},"area_caveat":"{caveat}""#
    ))
}

struct Geometry(H);
impl Drop for Geometry {
    fn drop(&mut self) {
        unsafe { OGR_G_DestroyGeometry(self.0) }
    }
}
impl Geometry {
    fn create(kind: c_int) -> Res<Self> {
        unsafe { Ok(Self(valid(OGR_G_CreateGeometry(kind), "create geometry")?)) }
    }
    fn add(&self, g: H) -> Res<()> {
        if unsafe { OGR_G_AddGeometry(self.0, g) } != 0 {
            return Err(fail("clone geometry"));
        }
        Ok(())
    }
    // Only call on GEOS overlay output, never to repair invalid input.
    fn collect_polygons(&self, g: H) -> Res<()> {
        valid(g, "overlay geometry")?;
        unsafe {
            if OGR_G_IsEmpty(g) != 0 {
                return Ok(());
            }
            match OGR_G_GetGeometryType(g) {
                3 => self.add(g)?,
                6 | 7 => {
                    for i in 0..OGR_G_GetGeometryCount(g) {
                        self.collect_polygons(OGR_G_GetGeometryRef(g, i))?;
                    }
                }
                1 | 2 | 4 | 5 => (), // point and edge contacts have no area
                _ => return Err("unexpected overlay geometry type".into()),
            }
        }
        Ok(())
    }
}
fn visit(layer: H, mut action: impl FnMut(&Feature) -> Res<()>) -> Res<()> {
    unsafe {
        OGR_L_ResetReading(layer);
        loop {
            CPLErrorReset();
            let p = OGR_L_GetNextFeature(layer);
            if p.is_null() {
                if CPLGetLastErrorType() >= 3 {
                    return Err(fail("read feature"));
                }
                break;
            }
            action(&Feature(p))?;
            if CPLGetLastErrorType() >= 3 {
                return Err(fail("process feature"));
            }
        }
        OGR_L_ResetReading(layer);
    }
    Ok(())
}
// GEOS can return a mix of surfaces and contacts even for polygon inputs.
// Keep area components together per overlay row and retain all scalar fields.
fn surface_only(src: H, dst: H) -> Res<()> {
    unsafe {
        let def = valid(OGR_L_GetLayerDefn(src), "input fields")?;
        for i in 0..OGR_FD_GetFieldCount(def) {
            if OGR_L_CreateField(dst, OGR_FD_GetFieldDefn(def, i), 0) != 0 {
                return Err(fail("copy field"));
            }
        }
        let outdef = valid(OGR_L_GetLayerDefn(dst), "output fields")?;
        if OGR_FD_GetFieldCount(def) != OGR_FD_GetFieldCount(outdef) {
            return Err("field count mismatch".into());
        }
        visit(src, |f| {
            let polygons = Geometry::create(MULTIPOLYGON)?;
            polygons.collect_polygons(OGR_F_GetGeometryRef(f.0))?;
            if OGR_G_IsEmpty(polygons.0) != 0 {
                return Ok(());
            }
            let dstf = Feature(valid(OGR_F_Create(outdef), "output feature")?);
            if OGR_F_SetFrom(dstf.0, f.0, 0) != 0
                || OGR_F_SetGeometry(dstf.0, polygons.0) != 0
                || OGR_L_CreateFeature(dst, dstf.0) != 0
            {
                return Err(fail("write polygon"));
            }
            Ok(())
        })
    }
}
fn coverage(layer: H, rows: usize) -> Res<f64> {
    if rows == 0 {
        return Ok(0.0);
    }
    let all = Geometry::create(7)?; // separate valid members, overlaps allowed
    unsafe {
        visit(layer, |f| all.add(OGR_F_GetGeometryRef(f.0)))?;
        CPLErrorReset();
        let union = Geometry(valid(OGR_G_UnaryUnion(all.0), "union coverage")?);
        let value = OGR_G_Area(union.0);
        if !matches!(OGR_G_GetGeometryType(union.0), 3 | 6)
            || OGR_G_IsValid(union.0) == 0
            || !value.is_finite()
            || value <= 0.0
            || CPLGetLastErrorType() >= 3
        {
            return Err("invalid union coverage".into());
        }
        Ok(value)
    }
}
fn project(path: &str, target: &str) -> Res<(Dataset, usize)> {
    let input = Dataset::open(path)?;
    let n = inspect(input.layer()?, path)?.0;
    if n == 0 {
        return Err(format!("{path}: empty input"));
    }
    let (_args, p) = strings(&["-f", "Memory", "-t_srs", target, "-nln", "projected"]);
    // GDAL utility API takes a mutable char** but does not retain these strings.
    let mut argv = p.iter().map(|&v| v as *mut c_char).collect::<Vec<_>>();
    unsafe {
        let opt = valid(
            GDALVectorTranslateOptionsNew(argv.as_mut_ptr(), EMPTY),
            "projection options",
        )?;
        let mut usage = 0;
        let mut h = input.0;
        let dst = GDALVectorTranslate(c("").as_ptr(), EMPTY, 1, &mut h, opt, &mut usage);
        GDALVectorTranslateOptionsFree(opt);
        let out = Dataset(valid(dst, "transform to requested EPSG")?);
        if usage != 0 || inspect(out.layer()?, "transformed")?.0 != n {
            return Err("projection lost features".into());
        }
        Ok((out, n))
    }
}
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn run(a: &[String]) -> Res<()> {
    if a.len() != 5 {
        return Err(USAGE.into());
    }
    let code = a[3]
        .strip_prefix("EPSG:")
        .unwrap_or(&a[3])
        .parse::<u32>()
        .map_err(|_| "invalid EPSG code")?;
    let target = format!("EPSG:{code}");
    let out = Path::new(&a[4]);
    if out.extension().and_then(|v| v.to_str()) != Some("gpkg") || out.symlink_metadata().is_ok() {
        return Err("output must be a new .gpkg file".into());
    }
    for suffix in ["-wal", "-shm", "-journal", ".aux.xml"] {
        if Path::new(&format!("{}{suffix}", a[4]))
            .symlink_metadata()
            .is_ok()
        {
            return Err(format!(
                "destination has an existing {suffix} sidecar; choose a fresh output path"
            ));
        }
    }
    unsafe {
        GDALAllRegister();
        let v = CStr::from_ptr(GDALVersionInfo(c("VERSION_NUM").as_ptr()))
            .to_string_lossy()
            .parse::<u32>()
            .unwrap_or(0);
        if v < 3070000 {
            return Err("requires GDAL 3.7 or newer".into());
        }
    }
    let (source, n) = project(&a[0], &target)?;
    let (mask, m) = project(&a[1], &target)?;
    let (zones, z) = project(&a[2], &target)?;
    let scratch = Dataset::create("Memory", "")?;
    let srs = unsafe { OGR_L_GetSpatialRef(source.layer()?) };
    let unit_info = units(srs, code)?;
    let clip_raw = scratch.add("clip_raw", srs)?;
    let clipped = scratch.add("clipped", srs)?;
    let (_c, cp) = strings(&["PROMOTE_TO_MULTI=YES", "SKIP_FAILURES=NO"]);
    unsafe {
        CPLErrorReset();
        if OGR_L_Clip(
            source.layer()?,
            mask.layer()?,
            clip_raw,
            cp.as_ptr(),
            EMPTY,
            EMPTY,
        ) != 0
            || CPLGetLastErrorType() >= 3
        {
            return Err(fail("clip"));
        }
    }
    surface_only(clip_raw, clipped)?;
    let (inside, _) = inspect(clipped, "clipped")?;
    let tmp_path = out.with_file_name(format!(
        ".geo-vector-{}-{}.gpkg",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    if tmp_path.symlink_metadata().is_ok() {
        return Err("temporary file collision".into());
    }
    let tmp = Tmp(tmp_path);
    let db = Dataset::create("GPKG", tmp.0.to_str().ok_or("invalid output path")?)?;
    let result = scratch.add("intersect_raw", srs)?;
    let final_layer = db.add("intersection", srs)?;
    let (_o, op) = strings(&[
        "PROMOTE_TO_MULTI=YES",
        "KEEP_LOWER_DIMENSION_GEOMETRIES=NO",
        "INPUT_PREFIX=src_",
        "METHOD_PREFIX=zone_",
        "SKIP_FAILURES=NO",
    ]);
    unsafe {
        CPLErrorReset();
        if OGR_L_Intersection(clipped, zones.layer()?, result, op.as_ptr(), EMPTY, EMPTY) != 0
            || CPLGetLastErrorType() >= 3
        {
            return Err(fail("intersect"));
        }
    }
    surface_only(result, final_layer)?;
    db.finish()?;
    let verify = Dataset::open(tmp.0.to_str().unwrap())?;
    let (rows, area) = inspect(verify.layer()?, "saved intersection")?;
    if unsafe { OSRIsSame(srs, OGR_L_GetSpatialRef(verify.layer()?)) } == 0 {
        return Err("saved CRS mismatch".into());
    }
    let union = coverage(verify.layer()?, rows)?;
    if union > area && union - area > area * 1e-9 {
        return Err("union exceeds sum: numerical instability".into());
    }
    // The union cannot exceed the sum; suppress harmless roundoff above it.
    let union = union.min(area);
    drop(verify);
    // Same-directory hard link atomically publishes without overwriting a concurrent result.
    fs::hard_link(&tmp.0, out).map_err(|e| format!("publish output: {e}"))?;
    println!("{{\"epsg\":{code},\"source\":{n},\"mask\":{m},\"zones\":{z},\"clipped\":{inside},\"features\":{rows},{unit_info},\"union_planar_area_crs_units_squared\":{union},\"sum_planar_area_crs_units_squared\":{area}}}");
    Ok(())
}
fn main() {
    let a: Vec<_> = env::args().skip(1).collect();
    if a.len() == 1 && matches!(a[0].as_str(), "--help" | "-h") {
        println!("{USAGE}");
        return;
    }
    if let Err(e) = run(&a) {
        eprintln!("geo-vector: {e}");
        std::process::exit(2);
    }
}
