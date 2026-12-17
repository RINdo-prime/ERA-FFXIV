# 从源码构建

普通玩家请看[安装说明](../README.md)。本页给准备修改代码的人。编译、测试和打包都不需要启动游戏。部分测试会读取本机已安装的客户端，找不到客户端时可能跳过相应检查。

## 目录

| 路径 | 内容 |
| --- | --- |
| `crates/er-ffxiv-core` | 职业接口、战斗、界面、渲染、音频与客户端读取 |
| `crates/job-*` | 四个职业的技能和状态 |
| `crates/sam-runtime` | 加载器调用的 DLL 入口 |
| `tools/ffxiv-mdl-reader` | Rust 提取工具及动画转换 |
| `tools/asset-pack` | C# 合成器入口，引用 `anibnd-packer` 和 `parts-converter` |
| `tests/data` | 职业数据和动作映射的离线校对表 |
| `profiles` | 离线加载配置、构建依赖、程序指纹和 95 项本地输出清单 |
| `scripts` | 启动、卸载、构建和封装 |

## 编译环境

在 Windows x64 上安装 Rust MSVC 工具链、Visual Studio C++ Build Tools、Windows SDK 和 .NET 10 SDK。参考构建使用 Rust/Cargo 1.99.1、.NET SDK 10.0.403 和 Windows PowerShell 5.1。首次构建需要获取 Cargo.lock 与 .NET 引用的依赖。以下命令均从仓库根目录执行。

```powershell
cargo test --workspace --locked --release
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev\build-runtime.ps1
```

默认构建不启用 `dev-weapon-grant`。该特性仅供开发测试。Rust 构建脚本使用 `target/w14-release`，并把本机 Cargo 和工作区路径映射为通用路径。

## 准备封装依赖

从上游获取下列文件，使用 `Get-FileHash -Algorithm SHA256` 核对，分别解压到仓库外。只需读取其中的文件，不必运行上游应用。

| 上游版本 | 文件 | SHA-256 |
| --- | --- | --- |
| [Smithbox 2.2.6](https://github.com/vawser/Smithbox/releases/tag/2.2.6) | `Smithbox_2_2_6_2026_09_20_b.zip` | `9a147c319dccad4b6dd2a5adcc6f2ba3a5c11c40b079520c05260cb19994b3d7` |
| [ME3 0.13.0](https://github.com/garyttierney/me3/releases/tag/v0.13.0) | `me3-windows-amd64.zip` | `a8b693c574106f20532ab1e8b58b2452f37370679b938a884fe75f87f9b68c2b` |

把下面两个参数换成实际路径。Smithbox 根目录应直接包含 `Andre.SoulsFormats.dll`、`Assets` 和 `Res`，ME3 根目录应包含 `bin` 和两份许可证。导入脚本会逐项检查 35 个文件，只向 `tools/vendor` 添加缺失的文件，遇到内容冲突会停止。该目录不进入 Git。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev\import-dependencies.ps1 -Smithbox '..\Smithbox' -Me3 '..\me3'
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev\build-asset-pack.ps1 -OutputDirectory .\target\w14-release\builder
```

## 生成本地测试包

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-release.ps1 -SkipBuild
```

去掉 `-SkipBuild` 会重新构建两个 Rust 程序和 C# 工具。默认输出到 `dist`，同名文件已存在时会停止。需要独立目录时加上 `-OutputDirectory .\dist\review`。

封装器会检查 `profiles/v2.4.0-tools.sha256.txt`。不同的工具链、源码或构建路径可能产生不同的程序指纹。如果要打包自己的修改，请在核对产物后，仅在自己的分支更新这三个条目的 SHA-256 和字节数，保留原有相对路径。不要把游戏文件或合成结果加入仓库。玩家端预检方法见[手册](USER_GUIDE.md)。

## 分发前

保留对应源码、上游版本、补丁、构建脚本和适用的第三方声明。详见[许可与依赖记录](../THIRD-PARTY-NOTICES.md)。本地打包成功只说明通过了文件检查。
