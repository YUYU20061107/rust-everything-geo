# Rust Geo Toolkit 0.3 | 四个独立的地理工作流

这是一套仿 Sculta 路线的可运行原型：复现四类任务，不启动原软件，不调用对应商业平台 API，也不承诺兼容它们的项目、插件或全部算法。以各工具的帮助和包内 README 为准。

| 路线 | Cargo 目录 | 程序 | 首版范围 |
|---|---|---|---|
| QGIS | `qgis/` | `geo-vector` | 重投影、裁切、相交及 GeoPackage 输出 |
| ArcGIS Pro | `arcgis/` | `geo-flow` | 可复跑点缓冲、空间连接和分组统计 |
| ENVI | `envi/` | `geo-classify` | GeoTIFF 多波段 K-means、NoData、类别合并与统计 |
| Google Earth Engine | `gee/` | `geo-composite` | STAC 筛选、质量掩膜、同网格像元中位数合成 |

## 构建和验收

在 Linux 上准备 Cargo / Rust、C 链接器与 GDAL 3.10（含 GeoTIFF、GeoPackage、GEOS 和 PROJ 支持）；GEE 路线的 STAC 和收据另需 `jq`、`sha256sum`。测试和跨工具演示会使用 GDAL 命令行及 Python GDAL 绑定。从 0.3 起，`geo-flow` 也用 GDAL/PROJ 检查坐标系。

```sh
bash verify.sh
GDAL_PYTHON=python3 bash integration/run.sh
cargo run --locked --manifest-path qgis/Cargo.toml -- --help
cargo run --locked --manifest-path arcgis/Cargo.toml -- --help
cargo run --locked --manifest-path envi/Cargo.toml -- --help
cargo run --locked --manifest-path gee/Cargo.toml -- --help
```

交付的是源码、示例和测试，不是四款商业软件的安装包。GDAL 保留成熟的文件驱动、坐标转换和栅格 I/O；因此不是把底层依赖也全部改成纯 Rust。GEE 路线不是地球引擎的云计算后端：日期和范围筛选影像，算的是能合法读取的、预先对齐的小批栅格。没有证明商业软件数值逐项等价，也没有测试全球尺度性能。

## 跨工具示例

`integration/run.sh` 生成临时的 STAC 和两景微型合成影像，分别计算红光、近红外中位数。用 GDAL 将两条输出堆叠后交给分类工具。检查脚本逐像元核对中位数、类别分组、掩膜和 CRS：8 个像元里 7 个有效，两个类别计数分别为 4 和 3。数据是人工构造的，无需网络或账号；该验收不代表在真实卫星场景上已经验证处理质量。

## Linux 预编译版

`bin-linux-x86_64/` 是此交付的 Linux x86-64 预编译程序。整体环境建议 glibc 2.39 或更新、GDAL 3.10（动态库 `libgdal.so.36`）及 `jq`。若解压器没有保留可执行位，先运行 `chmod +x bin-linux-x86_64/geo-*`。Windows、macOS、ARM 未实测，不要使用这些 Linux 二进制；可从源码尝试构建。

```sh
mkdir -p out
bin-linux-x86_64/geo-vector qgis/examples/source.geojson qgis/examples/mask.geojson qgis/examples/zones.geojson 3857 out/overlay.gpkg
bin-linux-x86_64/geo-flow arcgis/examples/survey.flow stats
bin-linux-x86_64/geo-classify envi/fixtures/two-band.tif out/classes.tif --k 3 --merge 3:2
bin-linux-x86_64/geo-composite gee/fixtures/items.json out/median.tif --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23
```

这些例子使用合成测试数据。再次运行前使用新的输出文件名；工具不会主动覆写已存在的目标。

## 0.2 回顾和 0.3 迁移

参见 `REVIEW.md`：复现结果、与成熟工具的差异和是否继续扩张的验证线。0.2 聚焦 GEE → ENVI 交接；保留 0.1 的单波段中位数模式与原包。本版 QGIS 分开报告逐条合计和去重并集，两个量都不是自动算出的地面面积。用 0.2 较旧的 `.flow` 计划时，需按 `arcgis/README.md` 补充坐标系声明。ENVI 到迭代上限仍不收敛时不交付分类图。

```sh
mkdir -p out
bin-linux-x86_64/geo-composite gee/fixtures/items.json out/observed.tif \
  --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23 --band B04 --paired-band B08
bin-linux-x86_64/geo-classify out/observed.tif out/classes-v02.tif --k 2
# 独立的人工反例及回归验收
python3 integration/observed_check.py bin-linux-x86_64/geo-composite bin-linux-x86_64/geo-classify
```

`observed.tif` 只含两条光谱波段，可直接分类。`observed.tif.provenance.tif` 是同网格但单独的来源序号／共同有效观测数栅格，不是分类输入；`observed.tif.json` 将来源序号对应到 STAC 景 ID。严格模式不会自动解决不同单位、未写入的定标元数据或不同网格。

## 0.3 真实影像核验（可复现，原影像不随包分发）

`integration/prepare_real_s2.py` 从 Element 84 Earth Search v1 的三个固定 Sentinel‑2 L2A Item 仅读取 64×64 像元的红、近红外和 SCL 小窗口。脚本先保留原始 NoData，再应用 STAC 的反射率线性定标，SCL 用最近邻重采样到同一 10 m 网格。需要网络、支持 curl 的 GDAL、Python osgeo 和 NumPy。已缓存原始 STAC 搜索结果时，可将 JSON 路径作为第二参数；没有缓存则按三景 ID 直接查找。

```sh
python3 integration/prepare_real_s2.py real-s2
bin-linux-x86_64/geo-composite real-s2/items.json real-s2/paired.tif \
  --start 2025-07-01 --end 2025-07-13 --bbox '-121.76,38.52,-121.75,38.53' --paired-band B08
bin-linux-x86_64/geo-composite --verify real-s2/paired.tif.json
bin-linux-x86_64/geo-classify real-s2/paired.tif real-s2/classes.tif --k 3
python3 integration/verify_real_s2.py real-s2 real-s2/paired.tif real-s2/classes.tif
```

它检查 CRS、谱值、所选景、共同有效景数和聚类 NoData 的传递。它不是地物分类精度评估（没有地面真值），也不是性能或跨传感器验证。
