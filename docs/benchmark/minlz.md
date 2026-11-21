# 安装器载荷 MinLZ 与 zstd 对比

2026-11-22。MinLZ 能缩短纯解压时间，包体代价取决于安装包里有多少相似的代理内核。以实测体积最小的 MinLZ Smallest SIMD 配置为例，完整多内核载荷比当前 zstd 大 47.25%，模拟单内核载荷大 10.12%。单内核样本的单线程解压从 254 ms 降到 76 ms。

## 样本和测量方法

从 Clash Nyanpasu v2.0.1 的 Windows x64 NSIS 安装包提取应用文件，用本仓库 `bef0690` 的 bundler 重新打包。两组样本都内嵌 WebView2 引导程序，VC++ 运行时按需下载。压缩后体积按载荷计算，安装器程序头部另计。 [Clash Nyanpasu v2.0.1 发行版](https://github.com/libnyanpasu/clash-nyanpasu/releases/tag/v2.0.1)

- **多内核样本**保留发布包里的代理内核和 `wintun.dll`，原始载荷为 333,396,801 字节。
- **单内核样本**只保留正式版 `mihomo.exe` 作为代理内核，移除 `wintun.dll`，保留主程序、服务及其余资源。原始载荷为 177,749,943 字节。

zstd 基线取自 bundler 产出的压缩流，使用 zstd 1.5.7、19 级、64 MiB 窗口、4 个压缩线程并开启帧校验和。8 MiB 窗口对照沿用其余编码参数。MinLZ 使用官方 Go 实现，以 Go 1.27.3 构建，将同一份原始载荷编码成带校验的流，使用 4 个压缩线程。每个 MinLZ 配置解压后均通过原始载荷的 SHA-256 校验。 [MinLZ 测试版本 `32eb41f`](https://github.com/minio/minlz/tree/32eb41f38fbe1c9a5c7cc675c6ffdd6b6b7b2eab)

测试主机为 Windows 11 x64、Intel Core i9-14900KF。压缩输入预读到内存，单线程测试固定到同一颗性能核心，两个解码器均按 64 KiB 读取。四线程列使用 MinLZ 的并行流 API，固定到四颗性能核心。预热后取 9 次耗时的中位数。计时包含压缩流校验，完整安装还要逐文件校验、写盘和执行安装操作。

## 多内核载荷

| 配置 | 压缩后字节 | 体积（MiB） | 单线程解压（ms） | 四线程解压（ms） |
| --- | ---: | ---: | ---: | ---: |
| zstd 19，64 MiB 窗口 | 79,371,228 | 75.69 | 411.19 | — |
| MinLZ Balanced，2 MiB 块 | 156,008,436 | 148.78 | 201.37 | 55.69 |
| MinLZ Balanced，8 MiB 块 | 154,961,346 | 147.78 | 225.39 | 65.72 |
| MinLZ Balanced SIMD，8 MiB 块 | 132,600,702 | 126.46 | 111.33 | 31.82 |
| MinLZ Smallest，8 MiB 块 | 141,739,518 | 135.17 | 199.35 | 55.51 |
| MinLZ Smallest SIMD，8 MiB 块 | 116,874,689 | 111.46 | 139.87 | 43.47 |

Smallest SIMD 单线程解压省 271 ms，载荷增加 35.77 MiB。相邻的 `mihomo.exe` 和 `mihomo-alpha.exe` 起点相隔约 58 MiB，zstd 的 64 MiB 窗口可以匹配这类跨文件重复。MinLZ 的匹配限于各自独立的块，单块最多 8 MiB。 [既有压缩窗口实验](compression.md#结论) · [MinLZ 块格式](https://github.com/minio/minlz/blob/32eb41f38fbe1c9a5c7cc675c6ffdd6b6b7b2eab/SPEC.md#independent-block-streams)

## 单内核载荷

| 配置 | 压缩后字节 | 体积（MiB） | 单线程解压（ms） | 四线程解压（ms） |
| --- | ---: | ---: | ---: | ---: |
| zstd 19，64 MiB 窗口 | 55,593,074 | 53.02 | 253.53 | — |
| zstd 19，8 MiB 窗口 | 56,136,007 | 53.54 | 254.82 | — |
| MinLZ Balanced，2 MiB 块 | 82,025,099 | 78.23 | 98.85 | 38.76 |
| MinLZ Balanced，8 MiB 块 | 81,492,850 | 77.72 | 109.90 | 36.74 |
| MinLZ Balanced SIMD，8 MiB 块 | 69,628,188 | 66.40 | 56.99 | 21.12 |
| MinLZ Smallest，8 MiB 块 | 75,168,728 | 71.69 | 98.07 | 31.71 |
| MinLZ Smallest SIMD，8 MiB 块 | 61,221,113 | 58.39 | 76.29 | 23.65 |

Smallest SIMD 单线程解压省 177 ms，载荷增加 5.37 MiB。zstd 把窗口缩到 8 MiB，载荷只增加 0.52 MiB（0.98%）。单内核布局的长距离匹配收益有限。`wintun.dll` 在原始样本中为 427,552 字节（0.41 MiB）。

## 与 MinLZ 官方基准的关系

MinLZ v1.3 官方基准让 SIMD Balanced 使用 2 MiB 块，对照 Go zstd 默认级别和 2 MiB 窗口。以 13 个数据集的几何平均值计，MinLZ 输出大 3.6%。用同样的块和窗口设置重压本报告的多内核载荷，MinLZ 输出 127.20 MiB，Go zstd 默认级别输出 126.98 MiB，相差 0.17%。安装器的基线使用 19 级和 64 MiB 窗口，支持更远的匹配。 [MinLZ v1.3 官方基准](https://github.com/minio/minlz/releases/tag/v1.3.0#benchmarks)
