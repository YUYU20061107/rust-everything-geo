# geo-point 0.1 · LAS 点云流式审计

灵感来自 PDAL 的点云筛选与统计流程。只读本地文件，不启动 PDAL、GDAL 或 Python，Rust 标准库即可。支持 **未压缩 LAS 1.2、点记录格式 0/1/2/3**。扫描文件并按矩形或长方体筛选统计，输出一条 JSON。不会生成新的 LAS，不是通用点云转换工具。

## 跑一次

在本目录执行，使用稳定版 Rust/Cargo（实测 1.100.1）与系统链接器。运行本身不要求 Python；Linux x86-64 预编译版可以直接使用，其他平台尚未实测。

```sh
cargo build --release --offline --locked
./target/release/geo-point fixtures/sample.las
./target/release/geo-point fixtures/sample.las --bbox 99,-43,101,-36 --exclude-withheld
./target/release/geo-point fixtures/sample.las --bbox 101,-36,9.5,101,-36,9.5
```

第二个例子：全文件 6 点，筛出 3 点，类别 2 有 2 点，类别 5 有 1 点，选中范围为 `[99,-43,9.5,101,-36,10.5]`。第三个例子把三个轴都限制为单一坐标，恰好命中 1 点。示例是人工合成数据，非真实测绘成果。

## 输入与解释

- 用法：`geo-point 文件.las [--bbox xmin,ymin,xmax,ymax 或 xmin,ymin,zmin,xmax,ymax,zmax] [--exclude-withheld]`。请直接输入 4 或 6 个用半角逗号隔开的数，不要输入“或”。每轴下限、上限都包含在内，四元范围不限制高程。默认包含 withheld；指定开关后才排除。
- XYZ 解码为 `有符号整数 × 每轴 scale + 每轴 offset`，范围参数使用解码后的坐标。按 f64 精确比较，绝不自动扩大范围；输入是十进制、点恰在边界时，二进制浮点舍入可能影响命中，请保留足够精度。未推断 CRS、地面距离或高程基准，**不转换单位、不重投影**，也不处理跨日界线。若不清楚坐标含义，请先检查原始数据说明与投影记录。
- `bounds` 为选中点范围，`file_bounds` 为实测全文件范围，两者均为 `[xmin,ymin,zmin,xmax,ymax,zmax]`，对应点集为空时为 null。`total_points` 是经记录长度及文件边界验证后完整扫描的总数，`selected_points` 是筛选后的点数。
- `class_histogram` 的 32 个位置对应类别编号 0–31，按选中点分类字节的低 5 位计数，不推断类别实际语义；高 3 位独立统计为 `selected_flags.synthetic/key_point/withheld`，标志可重叠，不可加总当作总点数。类别计数之和等于选中点数。
- `header_bounds` 是文件头声明的全局范围，用于核验而非预筛。`header_bounds_match` 比较实测与声明的各轴边界，允许半个刻度或 `16 × f64::EPSILON × |实测值|` 中较大者；空文件为 null。`file_returns_1_to_5`、`header_returns_1_to_5`、`header_returns_match` 都对全文件计算。`invalid_return_records` 是回波记录不满足 `1 ≤ 序号 ≤ 本脉冲回波总数 ≤ 5` 的点数；按序号归入 1–5 对应槽，序号超范围的不入槽。发现范围或回波账目不符时仍返回实测值；质量把关不能只看退出码。
- 成功时退出码 0。结构错误、格式不符、非有限坐标或非法参数返回 2，诊断写入 stderr，不输出半截统计。只在标准输出写入失败时返回 1。输出重定向请使用新路径，不要把输入文件作为重定向目标。

## 范围边界与验收

只读单个可定位的普通文件，要求正数有限缩放、有限偏移、合法头范围、有效 VLR 边界、足够的记录长度和与声明完全一致的点区长度。允许每条记录尾部扩展字节；不解码 GPS 时间、颜色、强度、自定义维度或投影 VLR，也不核验所有 LAS 字段。拒绝 LAZ、其他 LAS 版本、保留格式标记、截断或未声明尾数据。扫描期间请保持文件不变。顺序一遍扫描，时间随点数和记录长度增长；应用缓冲是 64 KiB 输入缓冲、一个最长 65535 字节记录及固定统计数组，不把点集载入内存。

```sh
cargo test --release --offline --locked
python3 tests/verify.py target/release/geo-point
# 仅 Linux，可选。临时写入约 24 MB 合成点云并给受测程序设置 16 MiB 虚拟地址上限
python3 tests/verify.py target/release/geo-point --stress
```

9 个 Rust CLI 测试覆盖 4 种格式、VLR 和扩展步长、截断、格式拒绝、异常值、标志、边界、空集和错误头统计。独立脚本按手工列出的坐标和标志核对 64 个窗口。Linux 实测 120 万点合成流在 16 MiB 地址空间限制下选中 60 万点；这是特定环境的功能与内存约束验证，不是跨平台性能保证。`fixtures/generate.py` 可重新生成 `sample.las`；`expected.json` 为示例完整输出。

格式依据：[ASPRS LAS 1.2 规范](https://www.asprs.org/a/society/committees/standards/asprs_las_format_v12.pdf)。
