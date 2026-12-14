# Geo-Rust 工具与调研汇总

日期：2026-12-14。此压缩包为已交付产物和已验收本地工具的合集，不是 143 个软件的替代版本。

## 我应该先打开哪个目录？

| 目录 | 内容与入口 |
|---|---|
| `street-view/01-pair` | 从带时间和位置的街景元数据筛选跨年候选。候选不是匹配真值。 |
| `street-view/02-locqc` | 对同一局部米制坐标框架的控制点和独立检查点分开统计定位残差；以检查点过验收线。 |
| `street-view/03-vpr` | 有独立正例后评估地点检索候选的 Recall@K、MRR 和覆盖。 |
| `street-view/04-split` | 查训练/检查数据跨划分的近坐标和同组泄漏。没有检测到泄漏不等于划分完全独立。 |
| `street-view/05-evidence` | 将点与候选和参数打包为本地 GeoJSON，在 QGIS 等工具里看结果。 |
| `rust-geo-v0.3` | 原四条路线：矢量叠加、空间点连接、影像聚类、同景合成与溯源。 |
| `geo-point-v0.1` | 未压缩 LAS 点云文件的流式裁切统计与文件头质检。 |
| `research` | 143 项调研目录、按领域的选型说明和技术复审。 |
| `previous-releases` | 原 0.1/0.2 ZIP 按原字节保留，用于复现实验，日常从 0.3 开始。 |

每个工具自带中文 README、样例、测试和 Linux x86-64 可执行文件。程序只读取本地数据，无需地图或云账户。街景五个 Linux 二进制需要 glibc 2.35 或更新（在 Debian 13 验收）；源码可自行构建。未核实 Windows、macOS 或移动端直接运行。部分 Geo-Rust 0.3 工具需要 GDAL、jq 或 sha256sum，详见各自 README。

## 推荐流程

先用独立的分组和坐标检查数据划分，再生成候选并在地图上抽查。候选表不能充当地面真值。准备人工或独立标定真值后才跑检索评分；若已有地理定位输出，用未参与拟合的检查点计算米制偏差。误差工具不自动知道坐标是否来自 COLMAP 局部重建、是否完成真实地理尺度变换、是否采用一致垂直基准，这些必须由实验者确认。

不把内置示例的成绩当作你的论文结果。对于外部数据，保留原始坐标与单位、原始拍摄时间、影像许可、划分策略和独立检查点。参考：地点检索数据与评测可以查看 [MSLS 项目](https://github.com/mapillary/mapillary_sls)，相机重建数据约定参考 [COLMAP 格式](https://colmap.github.io/format.html)。

### 两步打开街景示例

以下命令在汇总目录根部运行，使用新建的输出目录。若只是查看最终结果，把下面生成的 GeoJSON 用 QGIS 打开即可。

```bash
mkdir -p demo-output
P=street-view/01-pair
E=street-view/05-evidence
"$P/bin-linux-x86_64/geo-pair" "$P/fixtures/views.csv" --radius 15 --max-heading 5 --missing-heading allow > demo-output/pairs.csv
"$E/bin-linux-x86_64/geo-evidence" "$P/fixtures/views.csv" demo-output/pairs.csv > demo-output/evidence.geojson
```

可在目录根运行 `sha256sum -c SHA256SUMS` 检查归档文件有无损坏。它不是发布者的数字签名。检索和误差示例请分别使用模块自带真值，不用上面的候选文件冒充真值。
