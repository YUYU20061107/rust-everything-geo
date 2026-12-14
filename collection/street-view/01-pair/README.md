# geo-pair 0.1 · 跨年街景候选配对

纯 Rust 本地命令行工具。只用已有位置、日期和可选朝向选出值得复核的照片对，不下载照片、不访问网络、不调用模型。**距离近且朝向接近不等于同一场景，也不说明街道发生了变化。**

## 从源码运行

在本目录使用稳定版 Rust 和 Cargo，无第三方依赖：

```sh
cargo build --release --offline --locked
./target/release/geo-pair fixtures/views.csv --radius 15 --max-heading 5
```

示例输出见 `fixtures/expected.csv`。两个候选分别是 city-a → city-b（约 1.112 m，5°）与跨日期变更线的 east-2022 → west-2024（约 11.120 m，2°）。加 `--missing-heading allow` 则另保留 city-a → city-d。结果重定向到新文件，不要覆盖输入。

## 输入与参数

- 命令：`geo-pair INPUT.csv --radius 米 [--max-heading 度 [--missing-heading reject|allow]]`。半径必填，非负；0 只取计算距离为零的点。
- UTF-8 CSV，允许 BOM、LF / CRLF。表头为 `id,lat,lon,year` 或 `id,lat,lon,date`，均可另加 `heading`；顺序任意，不接受重复或其他列。允许引号包裹字段，字段内双引号写两遍，不支持跨行。去掉各字段首尾空白。id 不得为空、含控制字符或重复，区分大小写。
- lat、lon 依次为 WGS84 纬度 [-90,90]、经度 [-180,180]，十进制度。年份为四位 0001–9999；日期为有效公历 YYYY-MM-DD，只比较年份，**跨年不保证间隔满一年**。
- heading 为相对同一北向顺时针的照片朝向 [0,360) 度，空字段或整列缺失表示未知。无 `--max-heading` 时保留未知；指定 0–180° 上限后，只要任一照片未知就默认跳过，可显式用 allow 保留。若未提供朝向列却设上限，默认结果为空。单独设置 `--missing-heading` 会报错。
- 输入和参数全部校验后才写 stdout；无匹配时只有表头。错误写 stderr，退出码 2；读取结果前请先检查退出码。把外部 CSV 导入表格软件时请将 ID 列设为纯文本。

## 输出与口径

`id_a,id_b,year_a,year_b,distance_m,heading_delta_deg,radius_m,max_heading_deg,missing_heading`。A 是较早年份；每对只出现一次，可一对多。按 (year_a, id_a, year_b, id_b) 升序，ID 用原始去空白后的 UTF-8 字节序。朝向差是最小圆周夹角（四舍五入至 10⁻¹² 度后比较）；未知则留空。末三列给出实际阈值与缺失策略，未设角度上限时对应列为空。阈值均含等号。

用单位球向量 u、v 和 `2R · atan2(‖u−v‖, ‖u+v‖)` 算大圆距离，R = 6,371,008.8 m，双精度。±180° 等价，同一极点不受经度影响。**这是球面近似，不是 WGS84 椭球精密测距**；不处理高程、重投影、定位误差或影像内容。临界样本请按实际定位误差留余量并人工复核。不同平台数学函数可能有末位差异。

空间哈希使用单位球三维坐标。弦长不超过弧长，每个坐标差也不超过弦长，因此网格边长取 radius/R 加舍入余量，仅需查本格及相邻 26 格，再精算距离。输入、索引及每个起点的局部排序需要 O(n) 内存（固定 ID 长度时），结果逐起点输出。高密度或超大半径下，候选数量可达平方级；不做全局一对一分配。

## 复验

```sh
cargo fmt --check
cargo test --offline --locked --release
python3 tests/oracle.py target/release/geo-pair
```

Rust 测试直接执行 CLI。可选 Python 3 标准库脚本用独立的穷举 haversine 算法，对照 220 条合成记录的 15 套半径和朝向设置，覆盖日期变更线、两极附近和一般区域，核对候选顺序、距离与朝向。示例为合成数据，未以真实影像检验召回率。
