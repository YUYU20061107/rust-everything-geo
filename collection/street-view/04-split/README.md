# geo-split-audit · 地理数据集跨分割泄漏检查

检查训练、验证、测试等不同分割之间，是否有**距离过近**或**共享路线／组标识**的样本对。适合街景定位数据的离线预检；仅用 Rust 标准库，不上传坐标，不依赖地图库。输入有地理信息和样本标识，输出也可能含敏感标识，请在本地妥善保管。

## 运行

Rust 1.85+，在本目录执行：

```sh
cargo build --release --locked --offline
cargo test --locked --offline
target/release/geo-split-audit examples/clean.csv --radius-m 25
target/release/geo-split-audit examples/leakage.csv --radius-m 25 --max-findings 20
```

第二个例子**预期退出码为 1**，不是运行失败。5 个样本共 8 个跨分割无序对，其中 2 对在 25 米内、2 对同路线、1 对同时满足两项，共 3 对需要复核。a/b 跨越日界线，约 11.12 米；a/c 很远但同路线；c/d 同位置、同路线。25 米只用于示例，应按采样间距、定位误差和评测协议预先确定阈值。

| 退出码 | 含义 |
|---|---|
| 0 | 完成检查，未发现触发规则的样本对；或显示帮助 |
| 1 | 完成检查，有疑似泄漏；标准输出仍为有效报告 |
| 2 | 参数、数据或读写错误。诊断写入标准错误，丢弃已有输出 |

如需在采用 `set -e` 的脚本里保存报告：

```sh
rc=0
target/release/geo-split-audit examples/leakage.csv --radius-m 25 > audit.json || rc=$?
case "$rc" in
  0) echo '未发现命中' ;;
  1) echo '有命中，请复核 audit.json' ;;
  *) echo '执行失败，不使用 audit.json' >&2; exit "$rc" ;;
esac
```

## 输入与判定

- UTF-8 CSV；表头必须含 `id,split,lat,lon`，顺序不限。可选一列 `group`、`group_id`、`route` 或 `route_id`。其他列忽略；多个分组列会报错。支持 BOM、CRLF、双引号包裹、双写双引号和引号内逗号；不支持跨行字段。
- 去除字段两侧空白后按大小写敏感的精确文本比较。每行 id 全局唯一且不能空；重复 ID 直接报错，不会去重。不同 ID 允许坐标重合。同一 split 内的重复位置不计入。至少要有两种非空 split。
- 使用十进制度，纬度 [-90,90]、经度 [-180,180]，必须有限。所有坐标应预先统一到同一地理基准，例如 WGS84。不做纠偏、投影识别或高度差计算。
- `--radius-m` 必填，范围 [0, π×6,371,008.8] 米，按球面大圆距离 **≤ 该值** 判定，包括日界线及南北极。使用双精度浮点而非椭球测地，临界距离可能与其他系统不同。0 米可检查重合点。
- 非空且相同的组号跨 split 即标记，不受距离限制。空值不会彼此匹配；没有分组列时只检查距离。不同采集批次若复用路线编号，应先组合成全局唯一标识。

## JSON 报告

标准输出是单个 JSON 对象，`schema_version=1`。含 `status`（clean 或 leakage）、`rows`、`splits`、半径及地球模型。`group_check` 为 absent（无分组列）、empty（全空）、partial（部分缺失）或 complete；无列时 `missing_group_rows` 等于总行数。

`cross_split_pairs` 是跨 split 无序对总数。`flagged_pairs = near_pairs + same_group_pairs - both_pairs`，两项皆中不重复计数。`findings` 按去除两侧空白后的 ID 对排序，内含双方 ID、split、米制距离及两个布尔命中标志。`--max-findings` 默认仅列出前 1,000 对，设 0 只看汇总；`findings_returned` 与 `findings_truncated` 表明证据是否截断。上限不影响统计总数。

## 能力边界

球面坐标先转单位球三维向量，用保守邻格筛候选，再逐对精算大圆距离。组内跨分割总数独立计算，不需要逐一枚举所有远距离组对。内存随输入和保留证据增长，密集重合点最坏仍需二次时间。测试覆盖日界线、极点、分组缺失、交集去重、输出上限、CSV 转义、异常输入及顺序不变性。

命中是复核线索，不是泄漏定论。允许跨时相重访同一地点的协议可能故意保留近邻。未命中也不能证明完全独立：缺失的路线、共享全景图、近重复视图、时间相关性、内容相似和地理分区设计需要单独审查。
