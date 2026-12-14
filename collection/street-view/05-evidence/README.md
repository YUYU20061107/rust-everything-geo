# geo-evidence · 跨年街景候选复核图层

将原始观察表与 geo-pair 输出的候选表拼为一个离线 GeoJSON。可以把它拖进 GIS，先看候选分布，再按 ID 回到原始资料复核。**这是候选关系，不是视觉匹配成功、实地变化或定位精度的证明。** 工具不读取照片、不访问网络，不需要任何 GIS 库。

## 快速试用

在本目录运行（Rust 2021 edition，含锁文件，零第三方 crate）：

```sh
cargo test --locked --offline
cargo build --release --locked --offline
./target/release/geo-evidence fixtures/views.csv fixtures/pairs.csv > evidence.geojson
```

如果已把 geo-pair 加到 PATH，可重新生成候选并联测：

```sh
geo-pair fixtures/views.csv --radius 20 --max-heading 10 --missing-heading allow > candidates.csv &&
./target/release/geo-evidence fixtures/views.csv candidates.csv > evidence.geojson
```

自带的是**合成样例**。结果应有 7 个观察点、3 个候选：普通连线 1 条、跨日界线 1 对、同址跨年 1 对。输入中的一条 ID 有中文、逗号和引号。可选独立检查：

```sh
python3 tests/check_geojson.py evidence.geojson        # Python 标准库逐字段核对自带样例
python3 tests/check_geojson.py evidence.geojson --ogr  # 另需 Python osgeo；核对 CRS 和几何类型
```

## 数据契约

- 观察 CSV：`id,lat,lon,year[,heading]` 或 `id,lat,lon,date[,heading]`。ID 唯一、非空、无控制字符且最长 1024 个 UTF-8 字节。WGS84 十进制度：纬度 [-90,90]，经度 [-180,180]。年份 0001–9999，完整日期按公历 YYYY-MM-DD 核验；航向 [0,360)，留空为未知。
- 候选 CSV：`id_a,id_b,year_a,year_b,distance_m,heading_delta_deg,radius_m,max_heading_deg,missing_heading`。必须引用观察表中两个不同的点，年份与原表一致且 A 早于 B。同一 ID 对不得重复。程序可导出筛选后的候选子集，逐行核验策略，不证明候选完整，也不要求全表参数相同。
- 距离按半径 6371008.8 m 的球面独立复算，允许与输入相差 0.000001 m；表列距离不得超过该行非负半径。半径为零时要求同一位置。两端有航向时复算最小圆周差（允许 0.000000001° 误差）；航向上限留空或 [0,180]。缺少任一航向时差值必须留空且策略为 allow。未设置上限时策略必须为 allow；设置时可为 allow 或 reject。
- 两表均允许调整列顺序，不接受多余列、重复列、空白行或跨行字段。UTF-8（可带 BOM），LF/CRLF，逗号分隔，双引号包裹字段，双写引号转义；字段两端空白会去除。每表最多 32 MiB、20 万条记录，内存排序，适合按城市或实验批次分片。空表须有表头。
- 输入错误返回 2，向 stderr 报错，校验完成前不写 stdout。Shell 的 `>` 会预先截断目标；保留旧版时请先重定向至新文件，成功后再改名。不要用输入路径当输出。

## 图层与边界

GeoJSON FeatureCollection，坐标固定为 **[经度, 纬度]**，先按字符串 ID 排序所有观察点（含未配对项），再按 (id_a,id_b) 排序候选。缺失值为 JSON null。混合几何的 GIS 阅读器可能按类型拆成几个子图层，若提示选择，请同时加载点、线与多点。建议将观察点按 year 分色，按 kind 区分观察和候选。

| kind | 几何 | 属性与解释 |
|---|---|---|
| observation | Point | id、year、date、heading。仅有年份时 date 为 null。 |
| pair | LineString | display=segment，坐标顺序 A→B，保留全部九个候选字段。直线只是连结示意，不是道路轨迹，也不用线长替代 distance_m。 |
| pair | MultiPoint | display=coincident（同址）、longitude_wrap（经差 ≥180°）或 pole（端点为极点）。只给两端，不画可能误导的横贯世界长线或零长线；重合点可能看上去只有一个，仍可查两个 ID。 |

仅做表间一致性核查，不能从数值范围自动发现所有错标坐标系、经纬倒置或错误日期。输出含所有位置与原始 ID，交给他人前请确认数据授权与位置隐私。
