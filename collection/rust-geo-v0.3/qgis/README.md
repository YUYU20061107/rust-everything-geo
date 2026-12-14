# geo-vector 0.3 · 面叠加与去重覆盖

单独运行的 Rust 命令行程序。输入三个文件，分别是待处理的面、裁剪范围、分区。输出 **GeoPackage**，图层名为 `intersection`。原始属性以 `src_` 开头，分区属性以 `zone_` 开头，裁剪范围的属性不写入。标准输出是单行 JSON，错误写入 stderr 并返回 2。程序不调用 QGIS、Python、ogr2ogr 或 shell。

## 快速运行

在本目录操作。安装现代稳定版 Rust/Cargo 和 **GDAL ≥3.7**（须有 Memory、GeoJSON、GPKG、GEOS 和 PROJ/EPSG 数据库；Debian 13 可安装 libgdal-dev 和 gdal-bin）。Rust 不依赖第三方 crate；直接动态链接系统 GDAL C ABI，测试另需 ogrinfo。Linux 一般能自动发现 GDAL，也可将 GDAL_LIB_DIR 设为包含 libgdal.so 的目录。若收到预编译 Linux 文件，先用 ldd 核对 libgdal.so 版本；不匹配时从源代码本机构建，不要强行替换版本号。

```sh
cargo test --locked --offline
cargo build --release --locked --offline
./target/release/geo-vector examples/source.geojson examples/mask.geojson examples/zones.geojson 3857 result.gpkg
ogrinfo -al result.gpkg
# 可选：使用 Python 标准库做独立整格计数，不依赖 GDAL 计算参考面积。
python3 tests/rectangle_oracle.py target/release/geo-vector 36
```

再次运行请换输出文件名，已有文件不会被覆盖。同名路径如残留 SQLite 的 -wal / -shm / -journal 文件或 .aux.xml，程序也会拒绝，不会擅自清理这些文件。参数顺序：

```text
geo-vector SOURCE MASK ZONES EPSG_CODE OUTPUT.gpkg
```

示例为人造矩形，不是实测地物。两个输入面中只有北园进入裁剪范围；分东西两区，各产出一个 MultiPolygon，字段含北园、7 和 west/east。重新打开成品检查其可读性及几何有效性后再发布。

```json
{"epsg":3857,"source":2,"mask":1,"zones":2,"clipped":1,"features":2,"area_model":"planar","crs_kind":"projected","axis_unit":"metre","metres_per_unit":1,"area_caveat":"web_mercator_distortion","union_planar_area_crs_units_squared":15492150162.364407,"sum_planar_area_crs_units_squared":15492150162.364407}
```

### 先区分“各行相加”和“覆盖了多少”

- `sum_planar_area_crs_units_squared`：相交结果逐行相加。源面、分区发生重叠或重复时，同一地区会计入多次，适合核对逐条明细。
- `union_planar_area_crs_units_squared`：对成品的所有相交结果求几何并集，只算一次覆盖面积，保留未覆盖的洞。不会合并成品中的属性行。例如一个平面面积 12 的带洞多边形落在两个完全相同的分区里，明细有两行，面积和为 24，去重覆盖为 12。仅在浮点舍入导致并集微幅超过面积和时压回面积和；超过相对容差 1e-9 时拒绝发布。
- 两者都是**目标坐标平面**的面积，单位均为 `axis_unit` 的平方，不是测地面积。`crs_kind=geographic` 时单位为角度单位的平方（如 EPSG:4326 的平方度），`radians_per_unit` 仅说明角度换算。投影 CRS 给出 `metres_per_unit`，这是线性单位换算系数，不能消除投影失真。`area_caveat=web_mercator_distortion` 提醒不要把 EPSG:3857 的投影面积当真实地面面积。其他投影也有各自适用范围；地面面积统计请选合适的等积投影并验证。
- 面与面只接触点、线时不产出区域。混合相交结果中只保留面分量；零覆盖生成一个可读的空图层和两个零面积指标。不对真实碎面做阈值删除或吸附。

## 实现与限制

- Rust 管理输入检查、处理顺序、坐标目标、属性前缀、输出复核和防覆盖发布；通过 GDALVectorTranslate 重投影，用 OGR_L_Clip 和 OGR_L_Intersection 执行叠加，重读成品并通过 OGR_G_UnaryUnion 求去重覆盖。底层几何、投影与格式编解码仍依赖 GDAL/GEOS/PROJ；不是纯 Rust 数值内核。
- 输入仅支持本地、单图层、非空、有效的 2D Polygon 或 MultiPolygon GeoJSON/GeoPackage。三个输入可有不同 CRS，由驱动识别；标准 GeoJSON 默认为 WGS84 经纬度。依赖 GDAL 识别坐标系；它可能将无法识别的旧式 GeoJSON crs 声明视为 WGS84。请核实输入，非标准元数据应先转换为有明确 CRS 的 GeoPackage。三者都转换至指定的水平二维 EPSG。只推荐简单标量字段，保留的是属性，不保证源 FID、字段域、样式或复杂类型原样保留。
- 中间数据驻内存，面向小至中等规模；输出目录需支持同目录硬链接。无效几何直接拒绝，不擅自修复。投影只处理现有顶点，无跨日界线自动切分或边界加密。拒绝地心、三维和无法识别的水平坐标系。地理坐标系按声明轴顺序和角度单位检查单个多边形范围，拒绝越界经纬度或经度跨度超过 180° 的部件；请先分割超大面或跨界面。这并不能发现所有错误坐标系、跨日界线或投影有效域问题。请使用可信本地文件。
- 集成测试从真实 CLI 入口执行，包括：投影后面积与独立 Web Mercator 公式比较、ogrinfo 复核几何/属性/CRS、不同 CRS 往返、空交集、拒绝覆盖、自交几何和无效 EPSG。0.3 新增独立整格面积核对、重叠、重复分区、洞、仅接触边线或点、混合几何、经纬度越界、立体坐标及陈旧伴随文件验证。只测了 Linux x86-64 / GDAL 3.10.3；没有与 QGIS 桌面版逐项比对。
- 官方参考：[GDAL 矢量 C API](https://gdal.org/en/stable/api/vector_c_api.html)、[OGR 图层叠加规则](https://gdal.org/en/stable/api/ogrlayer_cpp.html)、[QGIS 矢量叠加](https://docs.qgis.org/testing/en/docs/user_manual/processing_algs/qgis/vectoroverlay.html)。
