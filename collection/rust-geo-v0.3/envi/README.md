# geo-classify · 多波段影像无监督分类

独立 Rust 命令行工具。与 ENVI 中常见的无监督分类、合并类别操作类似，不调用 ENVI 或 IDL，不承诺与商业软件分类结果相同。

## 离线构建与示例

需要近期稳定版 Rust + Cargo、系统 C 链接器和 GDAL ≥3.7（建议安装开发包，须含 GTiff 驱动）。无第三方 Rust crate。Linux 可自动识别 ldconfig 中的版本化 libgdal.so，也可设置 GDAL_LIB_DIR 指向包含标准 libgdal.so 的目录。已测试 Debian 13 / GDAL 3.10.3。以下命令在 envi 目录运行：

```sh
cargo build --release --locked --offline
cargo test --locked --offline
./target/release/geo-classify fixtures/two-band.tif target/classes.tif --k 3
./target/release/geo-classify fixtures/two-band.tif target/merged.tif --k 3 --merge 3:2
```

输出路径必须是可写目录下的新文件。结果 GeoTIFF 为单波段 UInt16，保留输入 CRS、六参数仿射变换及尺寸，0 表示无效像元。stdout 与同名追加 .json 文件内容相同，含参数、收敛情况、原始聚类中心、合并映射及逐类像元数。示例 12 个像元中，任一波段 NoData 或 NaN 的 3 个像元剔除；其余 9 个像元分成 [3,3,3]，合并后 [3,6,0]。这是**像元数，不是面积**。未赋予水体、建筑等语义。

## v0.3 · 收敛、数值和交付完整性

- **不再发布未收敛结果。** 每次更新均值后，只有合并前的标签与这些中心构成固定点才成功。标签连续两次不变时已满足条件；到达迭代上限但最后标签刚改变时，额外做一遍只读的最近中心检查，不增加更新次数。若存在会改变的标签，退出码为 2，不写出结果；解决方法是增加 `--max-iter` 或检查数据。成功报告中的 `iterations` 是均值更新次数，`fixed_point_verified` 和 `converged` 为 true。这不能保证全局最优。
- **避免静默数值错误。** 以逐维 hypot 计算欧氏距离，避免将极小差值平方成 0；补偿求和计算中心，降低大幅相消的影响。有效样本绝对值超过 1e140 时要求先缩放。浮点相等与临界距离仍受数值精度限制。
- **保留像元含义。** 报告和 GeoTIFF 记录 `AREA_OR_POINT`（未指定按 Area 处理）。若输入明确标记为 alpha 波段，或两个波段的描述恰好为 `scene_index`、`shared_count`，程序拒绝分类，防止把透明度或 GEE 的来源索引当作光谱。仍须主动检查未标识的 QA 波段。将 GEE 的配对光谱 GeoTIFF 送入分类器，不要传入附属的 `.provenance.tif`。
- **发布约束。** 只对可信的本地输入和输出目录使用。若目标文件、报告或同名追加的小写 `.msk`、`.aux.xml`、`.ovr`、`.msk.aux.xml` 已存在，拒绝发布。先在相邻临时目录写完整结果，再用硬链接依次发布栅格和 JSON；文件系统必须支持硬链接。若发布报告失败，尝试回滚栅格。两个文件不是跨文件原子事务，进程突然终止或掉电可能留下单个文件。自动化调用请以退出码 0 和两份齐全的产物为准。
- **独立复核。** `python3 tests/verify_numerics.py target/release/geo-classify`（需 GDAL 和 NumPy）先用精确分数枚举一维两类切分，再生成 1024 × 1024 × 4 合成影像，独立核对每个类别、中心与无效像元。该检查不是实景精度报告。

## v0.2 · 先选择数值空间，再比较聚类

若任一波段的 GDAL scale ≠ 1 或 offset ≠ 0，省略参数会退出（状态 2），不产生结果文件。两种选择都先在原始值空间跨波段检查 NoData、非有限值和 GDAL 掩膜，只转换通过检查的像元。

- `--sample-values raw`：按原始存储值聚类，不做定标。
- `--sample-values physical`：逐波段计算 `原始值 × scale + offset`，再进行聚类。非有限换算结果报错。仅使用 GDAL 波段自带的线性参数，不读取外部定标表。
- 未设置 scale/offset 时分别按 1/0 处理。所有波段均为恒等变换时允许省略选项。任何模式下明确报告为非有限的元数据都会报错。
- JSON 中 `sample_values` 表示实际数值空间，`sample_policy` 为 `explicit`（显式选择）或 `identity-only`（默认）。`band_scales`、`band_offsets` 按输入波段顺序记录有效参数，聚类中心属于所选数值空间。

```sh
./target/release/geo-classify fixtures/scaled.tif target/raw.tif --k 2 --sample-values raw
./target/release/geo-classify fixtures/scaled.tif target/physical.tif --k 2 --sample-values physical
```

这个双波段合成样例的前两行，原始值模式均为 `1 1 2 2`，换算模式均为 `1 2 1 2`；最后一行均为 `0 0 0 0`，分别排除了两个波段的 NoData、一个 NaN 和一个掩膜无效像元。两次类别计数同为 [4,4]，仅比较计数会漏掉空间分组的变化。

## 约定和限制

- 使用同一文件的所有波段，输入应为带 CRS、可逆仿射变换的栅格。支持常见实数浮点和 8/16/32 位整数。逐波段检查 GDAL mask、NoData、非有限数。需提前剔除 QA、透明通道等不参与聚类的波段，并完成配准、量纲对齐。本程序可按 GDAL 元数据线性换算，但不自动标准化，也不推断缺失的遥感定标参数。
- 以首个有效像元为第一中心，后续选到已有中心集合最近距离最大的像元。同距选行优先首个，分配时同距选较小类号。Lloyd 迭代，按欧氏距离选最近中心，无随机种子。输入顺序变化可能改变类别编号，不能把不同景的同一编号直接视为同一地物。
- --k 1–256；--max-iter 1–10000，默认 100。达到上限且未形成固定点时拒绝输出。有效像元或不同光谱不足、出现空类时报错。全量内存计算，上限 3200 万个波段采样值（宽 × 高 × 波段数）。非大场景流式算法。
- --merge 3:2,4:2 表示将 3、4 都并入 2，仅在聚类后改变标签，不重新训练。类号从 1 开始，无效 0 禁止合并。拒绝自映射、重复源、链和环。pixel_counts 和 centers_before_merge 按 class_ids 对齐，合并后保留空类的零计数。
- fixtures 为合成的真实格式 GeoTIFF，不是实测地表数据。Rust 集成测试直接启动 CLI，不依赖 Python。如已安装 Python GDAL 和 NumPy，可执行 python3 tests/verify_gdal.py target/release/geo-classify 独立复验投影、仿射、类型、掩膜、标签与 JSON；fixtures/generate.py 仅供重建测试影像。
