# 街景五工具复核

程序均为独立 Cargo 包；本页命令从汇总包根目录执行。验证脚本使用 Python 标准库（可选 GDAL 回读），仅生成临时合成样本，不上传数据，也不评估真实模型精度。

```bash
B=street-view
X="$B/verification"
for D in "$B"/0*; do cargo test --locked --offline --manifest-path "$D/Cargo.toml"; done
python3 "$X/accept_pair.py" "$B/01-pair/bin-linux-x86_64/geo-pair"
T=$(mktemp -d)
python3 "$X/loc_oracle_setup.py" "$T/loc.csv" "$B/02-locqc/bin-linux-x86_64/geo-loc-qc"
python3 "$X/vpr_oracle.py" "$B/03-vpr/bin-linux-x86_64/geo-vpr-score"
python3 "$X/split_oracle.py" "$B/04-split/bin-linux-x86_64/geo-split-audit"
python3 "$X/evidence_oracle.py" "$B/01-pair/bin-linux-x86_64/geo-pair" "$B/05-evidence/bin-linux-x86_64/geo-evidence"
```

根目录 SHA256SUMS 仅用于复核压缩包内容，解压后即可检查，生成的样例输出或 Cargo target 不属于原文件列表。

另有独立验收者编写的 `reviewer_blackbox.py`。它接受一个包含五个可执行文件的目录，例如从汇总根目录运行：

```bash
Q=$(mktemp -d)
cp street-view/0*/bin-linux-x86_64/geo-* "$Q/"
python3 street-view/verification/reviewer_blackbox.py "$Q"
```
