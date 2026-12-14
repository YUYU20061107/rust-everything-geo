# 独立点云验收

使用 [PDAL 仓库固定版本的 LAS 样例](https://github.com/PDAL/PDAL/blob/95bedea9bc7ec8dd1d5905dcea9fa641225a8266/test/data/las/1.2-with-color.las)，不在包中二次分发；本文件夹的脚本可下载固定数据并校验 SHA-256。Python 参考实现依赖 laspy 和 NumPy，运行 Rust CLI 不需要二者。

| 检查 | Rust 与 laspy 一致的结果 |
|---|---|
| 全文件 | LAS 1.2 / 点格式 3；1,065 点；类 1 有 789 点，类 2 有 276 点 |
| 三维框 | 120 点；类 1 有 83 点，类 2 有 37 点 |
| 选中范围 | 完整输入和裁切的 XYZ 边界均与参考读取器一致 |
| 回波核对 | 点记录计数 925 / 114 / 21 / 5 / 0，和文件头一致 |

```bash
# Python 环境需已安装 laspy、numpy；demo-pdal.las 不应已存在。
python3 validation/verify_pdal_fixture.py bin-linux-x86_64/geo-point demo-pdal.las --fetch
```

外部样例测试不是 PDAL CLI 完整等价性或性能测试。工具在文件坐标空间筛选，不解释 CRS、不做重投影、不判断坐标是否米制；框限单位须由数据提供方确认。
