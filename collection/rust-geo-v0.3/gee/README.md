# geo-composite · 本地影像集合合成

从本地 STAC ItemCollection（GeoJSON FeatureCollection）筛选影像，按像元读取质量分类，计算单波段中位数，或选择实测的双波段光谱对。独立的 Rust 命令行程序，不需要 Earth Engine、云账号或网络。**不是** GEE 云端运行时，不递归解析 Catalog，不请求在线 STAC API。

## 运行

在本目录执行。需要 Rust 1.85+（2021 edition）、系统链接器、GDAL 3.7+ 动态库（含 GTiff）、jq（用 1.7 验证）与 GNU coreutils 的 `sha256sum`。Linux 自动通过 ldconfig 查找 libgdal，也可指定 `GDAL_LIBRARY=/绝对路径/libgdal.so`。无第三方 Rust crate。测试另需 gdal_translate 和 gdalinfo。

```sh
cargo test --offline --locked
cargo run --offline --locked -- fixtures/items.json target/red.tif \
  --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23 --band B04 --qa SCL
gdalinfo target/red.tif
jq . target/red.tif.json
```

预期：5 景中选中 s0、s1、s2；s3 在截止日，s4 在范围外。24 个像元中 23 个有效，总有效样本 65。首行值为 -9999、111、402、408、814、815。第 4 个像元仅 403 和 413 有效，第三景为 NoData，故取 408。输出路径或同名 .json 已存在时拒绝覆盖。换 `--band B08` 与新文件名可独立计算近红外；分别合成的多波段不一定来自同一观测时间。

## 0.3：可核对的输入、来源与计量约束

```sh
cargo build --release --offline --locked
target/release/geo-composite fixtures/items.json target/audit.tif \
  --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23 \
  --band B04 --paired-band B08 --tie-break id
target/release/geo-composite --verify target/audit.tif.json
# 可选：Python + GDAL 独立核对 7 景合成的每个像元及文件摘要
python3 tests/verify_observed.py target/release/geo-composite
```

- **哈希回执**：清单中的 `receipts` 覆盖原始 STAC 文件、入选资产和 GDAL 枚举的本地依赖（含外部 mask、PAM 等），以及合成栅格和可选来源栅格。对输入在合成前后做两次 SHA-256 比较，这会增加磁盘读取量。输出若已存在同名 `.aux.xml`、`.msk` 或 `.ovr` 则拒绝；`--verify` 会重算所有所列文件的摘要，并拒绝这三类未登记的同名伴随文件。输入路径相对于**原命令工作目录**，输出文件名相对于清单所在目录；绝对输入路径也会原样记录，公开分享前检查路径。正常例子验证 12 个文件，内容变化或文件缺失即返回非零。
- **边界**：仅用于可信、处理期间不变的本地文件、目录和清单。哈希不是签名，不证明清单来源或真实性；校验不重新运算，也不验证修改过的清单内所有科学参数。外部扩展配置、环境、运行库和未被 GDAL 发现的依赖不在清单内。请勿在处理期间编辑资产，防止并发写入；进程异常中断后可能有部分文件，必须等待退出码为零且清单校验通过。
- **同景择优**：默认 `--tie-break first` 保留入选顺序。恰好两个共同观测时，两者到中点在数学上必然等距，即使浮点舍入造成中点偏差，也按明确的平局规则选。可选 `--tie-break id` 使用最小的 UTF-8 景 ID；多于两景时按 Float64 计算距离，只有数值相同才视为并列。输入排序改变后，来源序号会随清单序号变化，应比较映射后的 ID，而非裸序号。
- **计量和掩膜**（仅双波段模式）：在资产、`raster:bands` 或 `bands` 的单波段声明中检查 `scale`、`offset`、`unit`、`nodata` 及对应的 `raster:` 前缀。缩放须为 1、偏移须为 0；有显式 NoData 时必须与 GDAL 的波段标记一致。所有入选光谱资产如声明单位，须全部声明且字面相同，缺失部分、与 GDAL 冲突或不一致则拒绝。SCL 只接受未声明或 1、category、class、dimensionless、unitless。未声明单位不表示数据已完成定标；相同标签也不能证明数值范围可比。单波段仍是原始值中位数，**不进行此预检或自动定标**。
- **独立验收**：7 景合成样本、每景 97×53 像元，两种平局模式分别逐像元比较 Python 参考结果，包括共同有效数、双波段实测值和来源景；另外用 hashlib 复算 24 个文件。包含缺测、云、重复光谱、Unicode ID 以及 Float64 中点恰好舍入到第二观测的反例。这不是生产场景或大规模性能测试。

## 0.2 新增：保留同一景的双波段观测

单独合成红光和近红外可能会拼出未曾观测过的数值对。样例首行第 4 个像元的可用观测是 s0 的 (403, 603) 和 s1 的 (413, 613)，各自取中位数得到 (408, 608)。下列命令按同一景选取两个值，在此处返回 (403, 603)。

```sh
cargo run --offline --locked -- fixtures/items.json target/pair.tif \
  --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23 \
  --band B04 --paired-band B08
gdalinfo target/pair.tif.provenance.tif
jq '.items[] | {scene_index,id,datetime}' target/pair.tif.json
```

每个像元先取通过 SCL、两个波段均有效且为有限数的**共同样本**。分别计算这批样本的两个坐标中位数，以其为参考点，从观测中选欧氏距离最近的一对。默认距离相同取筛选后输入顺序最靠前者，不按日期重排；0.3 可改为按 ID 决胜。这是“离中位数最近的观测光谱”，不是最小化到所有样本距离总和的严格 medoid。每个像元独立选景，并不保证整幅图是同一天。**距离使用未经归一化的原始值，须先保证各景和波段量纲、数值尺度可比**，否则大范围波段可能主导选择。双波段模式拒绝 GDAL 元数据中 scale 非 1 或 offset 非 0 的资产；先将光谱变换到可比物理单位，再使用不带缩放的分类层。0.3 也检查常用 STAC 波段字段；不读取未列明的自定义字段，也不能自动察觉没有元数据的单位差异。单波段模式仍按原值计算。

- `pair.tif`：只有两个 Float64 波段，顺序 B04、B08，保留同一景的实际样本，可直接作为分类程序输入。无共同有效样本时两值均为 -9999。双波段模式拒绝复数、64 位整型或输出值与 NoData 冲突的数据。
- `pair.tif.provenance.tif`：同网格 UInt32 两波段。第一波段是所选景的 **1 起始**序号，对应 JSON 中 `items[序号-1]`；第二波段是共同有效景数。无观测时均为 0。不要把这两层当成光谱特征输入分类器。
- `pair.tif.json`：包含输出波段顺序、共同有效样本数、距离与平局规则、逐景序号及三个资产路径。现有输出、清单或来源栅格均不会被覆盖。
- 上述样例有效像元 23，累计共同有效样本 65；首行来源编号为 0、1、1、1、2、2，计数为 0、2、1、2、3、3。CLI 测试逐像元核对来源，另测试只有第二波段缺测的情况。

## 通用输入与默认单波段算法

- 只对可信本地数据运行。STAC 每条 Feature 需有 stac_version、唯一 id、四元 bbox、properties.datetime（UTC，以 Z 结尾）和两项 assets。href 为相对集合文件的本地路径或绝对路径。默认数据键 B04、分类键 SCL。输入格式参见 fixtures/items.json。
- 日期按 UTC 整天左闭右开。bbox 为 WGS84 西、南、东、北，不支持跨日界线；只比较外包矩形是否有正面积交集，不比较精确几何，**不裁切**输出。
- 每个资产必须是单波段且已配准。宽高、六参数仿射变换和 GDAL 返回的 CRS WKT 严格相同，否则拒绝。真实 Sentinel-2 的 SCL 与 B04 常不同分辨率，应先用**最近邻**把分类栅格配到目标网格；不可对类别求双线性插值。
- 使用 Sentinel-2 L2A SCL 保守约定：仅 4 植被、5 非植被、6 水体视为有效；其余类别（包括阴影、云、卷云、雪冰、未分类）排除。这不是通用云检测器，换 QA 键不会改变类别含义。另排除 GDAL 掩膜无效、NoData、非有限值。按原始数值合成，不套用 scale/offset，不做辐射校正，输入须先统一量纲。
- 每行缓存各景有效值，逐像元排序，偶数样本取中间两数平均，无有效样本记 -9999。中位数转 Float32 若溢出或与 NoData 冲突则报错。输出单波段 GeoTIFF 保留 CRS 和仿射变换。配套 .json 记录筛选条件、入选 ID、时间、数据和分类路径、网格与有效计数，0.3 另含文件 SHA-256。
- Rust 负责命令行、栅格一致性、掩膜、中位数计算和导出；GDAL C API 负责栅格 I/O，jq 做 STAC 筛选和 JSON 编解码。所有入选数据集保持打开，适合本地中小集合，非分布式计算。样例为**人工合成**，可用带 osgeo 的 Python 运行 tests/make_fixtures.py 重建；正常运行和测试无需 Python。
