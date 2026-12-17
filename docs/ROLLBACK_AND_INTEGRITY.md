# ERA-FFXIV v2.4.0 回退与完整性校验

## 手动校验玩家包（可选）

正常安装只需下载玩家 ZIP。如需确认下载完整，请在 ZIP 所在目录打开 PowerShell，运行下面的命令，将结果与[发行页](https://github.com/RINdo-prime/ERA-FFXIV/releases/tag/v2.4.0)列出的玩家包 SHA-256 对比。若结果不同，请重新下载。

```powershell
Get-FileHash -Algorithm SHA256 .\ERA-FFXIV-v2.4.0-Steam.zip
```

发行页另附 `ERA-FFXIV-v2.4.0-Steam.zip.sha256`，可用文本编辑器打开，离线核对同一校验值。

## 启动器自动校验

- `MANIFEST-SHA256.txt` 校验程序、脚本、配置、文档、ME3 和两份自包含工具。
- `profiles/ASSET-HASHES.txt` 记录 95 项本地输出的哈希、大小与相对路径。ZIP 不附带这 95 个文件。首次启动在独立临时目录生成，通过校验后移入 `mod-assets`。
- `Launch-ERA-FFXIV.cmd --dry-run` 只做预检。缺少缓存时提示首次使用。`--prepare-only` 只准备缓存。两个模式都不会启动游戏。
- 同时只能运行一个启动器。客户端更新、资产损坏或多余文件会触发重新合成。若合成失败，请保留报错，核对客户端版本和剩余空间。旧缓存可能位于 `.era-previous-*`。意外中断后可重试，遇到未受管理目录提示时请解压到新目录。
- 首启需要 Steam 游戏通常安装的 Visual C++ x64 运行库。测试客户端为 FF14 国服 2026.11.25.0000.0000 和法环 1.16。其他客户端若与固定清单不同会停止启动，切勿自行跳过检查。

## Smithbox 压缩包校验

首次准备需要 [Smithbox 2.2.6](https://github.com/vawser/Smithbox/releases/tag/2.2.6) 的 `Smithbox_2_2_6_2026_09_20_b.zip`。文件大小为 296,403,683 字节，SHA-256 为 `9a147c319dccad4b6dd2a5adcc6f2ba3a5c11c40b079520c05260cb19994b3d7`。自动下载和手动提供均使用相同校验值。卸载时如需保留这个压缩包，请在删除目录前将其移出。

## 回退到旧版本

退出游戏，再从你保留的旧目录运行原来的启动器。每个版本请使用各自的脚本、DLL 和配套文件。不同版本可能共用同一份模组存档，切换版本前建议自行备份存档。

删除新目录前，请先备份想保留的 `logs` 下的 TOML 设置。需要重新安装时，把 ZIP 解压到新目录即可。

## 恢复 Steam 原版启动

1. 退出《艾尔登法环》，双击解压目录中的 `Uninstall-and-Restore.cmd`。脚本会自动查找 Steam 游戏目录，需要时可手动选取 `eldenring.exe`。
2. 确认终端显示「6/6 项原版 1.16 文件匹配，未发现所检查的 Mod 残留」。若提示校验失败，请先核对选择的目录与版本，必要时使用 Steam 的「验证游戏文件的完整性」。Steam 可能会更新游戏版本，请在再次启动 Mod 前重新核对 1.16 哈希。
3. 直接从 Steam 启动《艾尔登法环》。如果要删除解压目录，可先备份 `logs` 中的 TOML 键位与音量设置。

默认清理发布目录 `logs` 下的临时日志。TOML 设置仅在你明确输入 Y 时清除。原版存档 `ER0000.sl2` 和 Mod 存档 `ER0000.ff14_samurai_native.sl2` 均保留。

只运行校验可在发布目录执行以下命令。路径无法自动发现时可加 `-EldenRingExe`。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall-and-restore.ps1 -VerifyOnly
```

## Steam 1.16 原版 SHA-256 基线

| 文件 | SHA-256 |
|---|---|
| `eldenring.exe` | `f9118fea2cfd8fa3901e8060bfadb1552cb2471771ded8a5b662c4e298ffb328` |
| `regulation.bin` | `b8cdab84c0772f66811fdc5176a381877ca6657b37d420cc2c1562a90d63870e` |
| `Data0.bhd` | `0686d2b966774a63772347d49ee84ce63c98a528865f6fca783023bb1d6059d7` |
| `Data1.bhd` | `403849069a7faad30e2c9bda68ea085dbb8e7d8dae4f7e4a96584feb3b101db1` |
| `Data2.bhd` | `91bf7294b31a9006ccc8f2b2ca0247d082dc990c05c5536f0f3f1bcbf35b1f67` |
| `Data3.bhd` | `752c756af40b27ba3eef376cb723bc8d317e3f93a4dd9fa2fdd88895c67979c4` |

[返回玩家手册](USER_GUIDE.md)
