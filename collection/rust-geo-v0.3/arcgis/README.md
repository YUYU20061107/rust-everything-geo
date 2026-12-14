# geo-flow · 可复用的空间分析流程

**问题：每个观测站 5 米内有多少个采样点？它们的读数如何？**

这是借鉴 ModelBuilder 串联地理处理步骤思路的独立 Rust 命令行程序。v0.3 固定执行点缓冲 → 点与圆空间连接 → 按中心汇总。没有 ArcGIS 依赖，不读取 ArcGIS 工程或模型，不提供可视化编辑，也不是通用 DAG 引擎。无第三方 Rust crate；借助系统 GDAL/PROJ 验证坐标参考系，点距离、连接和汇总均由 Rust 实现。

## 直接试验

在当前目录运行。需要 Rust、Cargo、C 链接器及带本地 PROJ 数据库的 GDAL 动态库（建议 3.10，已验证 Debian 13、GDAL 3.10.3、Rust 1.100.1）。Linux 构建可通过 ldconfig 发现动态库，也可指定含 libgdal.so 的 `GDAL_LIB_DIR`。不需在线服务或 ArcGIS。预编译版链接 `libgdal.so.36`。

```sh
cargo test --locked --offline
cargo run --quiet --locked --offline -- examples/survey.flow check
cargo run --quiet --locked --offline -- examples/survey.flow buffers
cargo run --quiet --locked --offline -- examples/survey.flow join
cargo run --quiet --locked --offline -- examples/survey.flow stats
```

最后一条命令与省略 stats 等效；输出应与 [expected.csv](examples/expected.csv) 一致。数据是合成样例。点 `p,2` 与 A、B 的距离均为 5 米，恰在边界，两边分别计入；远处的 p4 不计入。C 附近无采样。

```csv
center_id,count,sum,mean,min,max
A,2,8,4,2,6
B,2,16,8,6,10
C,0,0,,,
```

## 换成自己的数据

复制并编辑 [survey.flow](examples/survey.flow)。UTF-8，每行一个键值对，整行注释以 # 开头；八项都必填，路径相对于计划文件，允许绝对路径。

```ini
version=2
units=m
buffer.input=stations.csv
buffer.crs=EPSG:32649
buffer.radius=5
join.input=observations.csv
join.crs=EPSG:32649
stats.field=reading
```

- 两个 CSV 都须含 `id,x,y`，列顺序不限。每层内 ID 必须唯一且非空，按原文区分大小写。观测点还要有 stats.field 指定的有限数值列；不隐式填补缺失值。支持双引号包裹、双写引号、逗号和 CRLF，不支持跨行字段。空图层须保留表头。
### 从旧计划迁移

1. 旧 `version=1` 不再运行。先从数据提供方核实各自 CRS、坐标顺序和单位；必要时将两份数据都**实际转换**至同一合适的当地米制投影。只改元数据不能把角度换成米。
2. 设置 `version=2`，填写 `buffer.crs` 和 `join.crs`。格式为 `EPSG:正整数`，两者须完全相同。示例的 EPSG:32649 仅用于 WGS 84 / UTM 49N 的合成测试，不是通用默认值。
3. 先运行 `check`。所有模式均用 GDAL 本地核实投影类型、二维、米单位和 EPSG 适用范围，并反投影两层各点检查是否在范围外包框内（边缘容差约 1e-8 度）。地理角度、英尺、缺失或不匹配的声明、无可用范围、无法反投影或越界均拒绝。不下载转换格网，不替换原坐标。

**边界：** 使用传统 GIS 的投影 x,y 顺序；CSV 无可信 CRS 元数据，检查可以拦下典型的误填，但不是 CRS 真伪证明。例如经纬度数字误标为 EPSG:3857 仍可能看似位于有效范围内，程序不会凭数值猜测坐标类型。边界框是粗筛，不检查精确边界、局部投影畸变或数据采集方法。计算的是投影平面格网米，**不是实地或大地线距离**；Web Mercator 尤其不适合精确测距。半径必须为正有限数。

### 输出和算法
- check 校验计划与两层数据，不做统计；buffers 同样校验两层，输出圆心和半径参数而非多边形。join 输出匹配对、欧氏距离和读数；每对最多一次，不做最近邻独占。stats 按中心输出计数、补偿求和、均值和极值；空组计数和总和为零，其余留空。
- 中心按 ID 字典序输出；观测按 x、ID 排序，二分定位横向候选后计算 hypot(dx,dy) ≤ 半径，无额外容差。使用 f64，边界精度受输入尺度影响；固定平台下不依赖 CSV 行序。两侧数据驻留内存，候选高度密集时最坏为全配对扫描；不保存整张匹配表。
- 运行错误写 stderr，含阶段标识，退出码 2；输入与 CRS 校验、统计溢出都会在写出 CSV 前报错。stdout 写入过程中的 I/O 错误仍可能留下部分行，**只使用成功退出的结果**。保存文件时不要重定向到原始输入；例如在新的工作目录中使用 `geo-flow /path/to/survey.flow stats > result.csv`。外部 ID 作为普通文本原样保留，导入电子表格时设为文本以免被当作公式。

## 可执行文件

```sh
cargo build --release --locked --offline
./target/release/geo-flow examples/survey.flow check
```

测试从实际 CLI 入口执行，覆盖重叠与边界、空组、CSV 引号、旧版迁移提示、角度/英尺/地心及不匹配 CRS、反投影越界、异常输入、后段统计溢出无部分结果、抵消误差与重排行序。另用 4,225 个格网点与 5 个中心做整数平方距离穷举对照，检查首尾多批次验证与无重复连接。未验证 Windows/macOS、超大数据性能、第三方软件一致性。
